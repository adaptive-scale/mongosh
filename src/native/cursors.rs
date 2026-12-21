//! Driver cursor ownership and batched reads.

use std::time::Duration;

use futures_util::StreamExt;
use mongodb::{
    bson::Document,
    options::CursorType,
    raw_batch_cursor::{RawBatch, RawBatchCursor, SessionRawBatchCursor},
};
use rquickjs::{Ctx, Exception, Result as JsResult, Value};

use super::{
    client_for, drive, opt_number, opt_object, parse_command_opts, runtime, with_session, ClientId, CursorId,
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
    if let Some(obj) = opt_object(options) {
        retryable_read = obj.get::<_, Value>("retryableRead")?.as_bool() == Some(true);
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
                drive(ctx, &conv, async {
                    let mut cursor = configure!(db.run_cursor_command(command)).session(&mut *session).batch().await?;
                    let first = cursor.stream(session).next().await.transpose()?;
                    Ok((cursor, first))
                })
            })?;
            (CursorEntry::WithSession { cursor, session: sid }, first)
        }
        None => {
            let (cursor, first) = drive(ctx, &conv, async {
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
pub(crate) fn cursor_more<'js>(ctx: &Ctx<'js>, handle: CursorId) -> JsResult<Option<Value<'js>>> {
    let conv = Conv::new(ctx)?;
    let Some(entry) = STATE.with(|s| s.borrow_mut().cursors.remove(&handle)) else {
        return Ok(None);
    };
    let (entry, result) = match entry {
        CursorEntry::Implicit(mut cursor) => {
            let result = drive(ctx, &conv, async { cursor.next().await.transpose() });
            (CursorEntry::Implicit(cursor), result)
        }
        CursorEntry::WithSession { mut cursor, session: sid } => {
            let result = with_session(ctx, sid, |session| {
                drive(ctx, &conv, async { cursor.stream(session).next().await.transpose() })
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

fn drop_cursor(entry: CursorEntry) {
    let _guard = runtime().enter();
    drop(entry);
}
