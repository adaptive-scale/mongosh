//! Driver cursor ownership and batched reads.

use std::{future::Future, time::Duration};

use futures_util::StreamExt;
use mongodb::{
    bson::Document,
    error::Error as MongoError,
    options::CursorType,
    raw_batch_cursor::{RawBatch, RawBatchCursor, SessionRawBatchCursor},
};
use rquickjs::{Ctx, Exception, Result as JsResult, Value};

use super::{
    block_on, client_for, drive, opt_number, opt_object, parse_command_opts, runtime, with_session, ClientId, CursorId,
    SessionId, STATE,
};
use crate::convert::Conv;

pub(super) enum CursorEntry {
    Implicit(RawBatchCursor),
    WithSession { cursor: SessionRawBatchCursor, session: SessionId },
}

pub(crate) struct OpenedCursor<'js> {
    pub handle: CursorId,
    pub first_batch: Option<Value<'js>>,
}

fn batch_to_js<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, batch: &RawBatch) -> JsResult<Value<'js>> {
    match Document::try_from(batch.as_raw_document()) {
        Ok(doc) => conv.document_to_js(&doc),
        Err(err) => Err(Exception::throw_message(ctx, &format!("invalid server reply: {err}"))),
    }
}

/// Keep the shell's jobs and timers moving while a read with a cancellation
/// signal is pending. The driver future stays pinned between timer wakes.
fn drive_with_signal<'js, T>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    signal: &Value<'js>,
    future: impl Future<Output = Result<T, MongoError>>,
) -> JsResult<T> {
    let Some(signal) = signal.as_object() else { return drive(ctx, conv, future) };
    // If cancellation drops a cursor-producing future, its resources still
    // need the driver runtime during drop.
    let _runtime = runtime().enter();
    let mut future = std::pin::pin!(future);
    loop {
        while ctx.execute_pending_job() {}
        if signal.get::<_, Value>("aborted")?.as_bool() == Some(true) {
            return Err(ctx.throw(signal.get("reason")?));
        }
        let delay = crate::timers::tick(ctx)?;
        if signal.get::<_, Value>("aborted")?.as_bool() == Some(true) {
            return Err(ctx.throw(signal.get("reason")?));
        }
        let result = block_on(async {
            match delay {
                Some(delay) => tokio::select! {
                    biased;
                    result = &mut future => Some(result),
                    _ = tokio::time::sleep(delay) => None,
                },
                None => Some(future.as_mut().await),
            }
        });
        match result {
            Ok(Some(Ok(value))) => return Ok(value),
            Ok(Some(Err(error))) => return Err(super::throw_driver_error(ctx, conv, error)),
            Ok(None) => {}
            Err(_) => return Err(super::throw_interrupted(ctx)),
        }
    }
}

/// Open a cursor-producing command and read its first batch. Follow-up
/// getMores reuse the driver cursor that owns these options.
pub(crate) fn cursor_open<'js>(
    ctx: &Ctx<'js>,
    client: ClientId,
    database: &str,
    command: &Value<'js>,
    options: &Value<'js>,
) -> JsResult<OpenedCursor<'js>> {
    let conv = Conv::new(ctx)?;
    let db = client_for(ctx, client)?.database(database);
    let command = conv.to_document(command)?;
    let opts = parse_command_opts(ctx, &conv, options)?;

    let mut cursor_type = None;
    let mut batch_size = None;
    let mut max_time = None;
    let mut comment = None;
    let mut retryable_read = false;
    let mut signal = Value::new_undefined(ctx.clone());
    if let Some(obj) = opt_object(options) {
        retryable_read = obj.get::<_, Value>("retryableRead")?.as_bool() == Some(true);
        signal = obj.get("signal")?;
        let tailable: Value = obj.get("tailable")?;
        let await_data: Value = obj.get("awaitData")?;
        if tailable.as_bool() == Some(true) {
            cursor_type =
                Some(if await_data.as_bool() == Some(true) { CursorType::TailableAwait } else { CursorType::Tailable });
        }
        batch_size = opt_number(&obj, "batchSize")?.filter(|n| *n > 0.0).map(|n| n as u32);
        max_time = opt_number(&obj, "maxTimeMS")?.filter(|n| *n > 0.0).map(|n| Duration::from_millis(n as u64));
        let c: Value = obj.get("comment")?;
        if !c.is_undefined() && !c.is_null() {
            comment = Some(conv.to_bson_value(&c)?);
        }
    }

    macro_rules! configure {
        ($action:expr) => {{
            let mut action = $action.shell_retryable_read(retryable_read);
            if let Some(criteria) = opts.criteria.clone() {
                action = action.selection_criteria(criteria);
            }
            if let Some(t) = cursor_type {
                action = action.cursor_type(t);
            }
            if let Some(n) = batch_size {
                action = action.batch_size(n);
            }
            if let Some(d) = max_time {
                action = action.max_time(d);
            }
            if let Some(c) = comment.clone() {
                action = action.comment(c);
            }
            action
        }};
    }

    let (entry, first) = match opts.session {
        Some(sid) => {
            let (cursor, first) = with_session(ctx, sid, |session| {
                drive_with_signal(ctx, &conv, &signal, async {
                    let mut cursor = configure!(db.run_cursor_command(command)).session(&mut *session).batch().await?;
                    let first = cursor.stream(session).next().await.transpose()?;
                    Ok((cursor, first))
                })
            })?;
            (CursorEntry::WithSession { cursor, session: sid }, first)
        }
        None => {
            let (cursor, first) = drive_with_signal(ctx, &conv, &signal, async {
                let mut cursor = configure!(db.run_cursor_command(command)).batch().await?;
                let first = cursor.next().await.transpose()?;
                Ok((cursor, first))
            })?;
            (CursorEntry::Implicit(cursor), first)
        }
    };

    // Keep driver resources in the Tokio context if decoding the first
    // batch fails and the cursor must be dropped here.
    let first_batch = match first.as_ref().map(|batch| batch_to_js(ctx, &conv, batch)).transpose() {
        Ok(first_batch) => first_batch,
        Err(error) => {
            drop_cursor(entry);
            return Err(error);
        }
    };
    let handle = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = CursorId(state.new_id());
        state.cursors.insert(id, entry);
        id
    });
    Ok(OpenedCursor { handle, first_batch })
}

/// Fetch a server batch. None means exhaustion; an empty tailable batch
/// is represented by a reply with zero documents.
pub(crate) fn cursor_more<'js>(ctx: &Ctx<'js>, handle: CursorId, signal: Value<'js>) -> JsResult<Option<Value<'js>>> {
    let conv = Conv::new(ctx)?;
    let Some(entry) = STATE.with(|s| s.borrow_mut().cursors.remove(&handle)) else {
        return Ok(None);
    };
    let (entry, result) = match entry {
        CursorEntry::Implicit(mut cursor) => {
            let result = drive_with_signal(ctx, &conv, &signal, async { cursor.next().await.transpose() });
            (CursorEntry::Implicit(cursor), result)
        }
        CursorEntry::WithSession { mut cursor, session: sid } => {
            let result = with_session(ctx, sid, |session| {
                drive_with_signal(ctx, &conv, &signal, async { cursor.stream(session).next().await.transpose() })
            });
            (CursorEntry::WithSession { cursor, session: sid }, result)
        }
    };
    let reply = result.and_then(|batch| batch.as_ref().map(|batch| batch_to_js(ctx, &conv, batch)).transpose());
    if matches!(reply, Ok(Some(_))) {
        STATE.with(|state| state.borrow_mut().cursors.insert(handle, entry));
    } else {
        drop_cursor(entry);
    }
    reply
}

pub(crate) fn cursor_close(handle: CursorId) {
    if let Some(entry) = STATE.with(|state| state.borrow_mut().cursors.remove(&handle)) {
        drop_cursor(entry);
    }
}

/// Close an opened cursor before returning to the shell.
pub(crate) fn cursor_kill(ctx: &Ctx<'_>, handle: CursorId) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let Some(mut entry) = STATE.with(|state| state.borrow_mut().cursors.remove(&handle)) else {
        return Ok(());
    };
    let result = match &mut entry {
        CursorEntry::Implicit(cursor) => drive(ctx, &conv, cursor.shell_close()),
        CursorEntry::WithSession { cursor, session } => {
            with_session(ctx, *session, |session| drive(ctx, &conv, cursor.shell_close(session)))
        }
    };
    drop_cursor(entry);
    result
}

fn drop_cursor(entry: CursorEntry) {
    let _guard = runtime().enter();
    drop(entry);
}
