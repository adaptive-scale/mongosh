//! Driver cursor ownership and batched reads.

use std::{future::Future, time::Duration};

use futures_util::StreamExt;
use mongodb::{
    bson::{Bson, Document},
    error::Error as MongoError,
    options::CursorType,
    raw_batch_cursor::{RawBatch, RawBatchCursor, SessionRawBatchCursor},
};
use rquickjs::{Ctx, Exception, Result as JsResult, Value};

use super::{
    client_for, drive,
    handles::{self, Pending, Slot},
    runtime, selection_criteria, with_session, CursorId, SessionId, STATE,
};
use crate::{
    command::{Operation, Request},
    convert::Conv,
};

enum DriverCursor {
    Implicit(RawBatchCursor),
    WithSession { cursor: SessionRawBatchCursor, session: SessionId },
}

#[derive(Clone, Copy)]
enum ReplyKind {
    Cursor,
    ClientBulkWrite,
    ChangeStream,
}

pub(super) struct CursorEntry {
    driver: DriverCursor,
    reply_kind: ReplyKind,
}

pub(crate) struct OpenedCursor<'js> {
    pub handle: Pending<CursorId>,
    pub first_batch: Option<Value<'js>>,
}

fn batch_to_js<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, batch: &RawBatch, kind: ReplyKind) -> JsResult<Value<'js>> {
    if matches!(kind, ReplyKind::Cursor) {
        return conv.decode_cursor_batch(batch.as_raw_document());
    }
    // Client bulkWrite reads summary counts and errors from the full command
    // reply. Change streams apply their own promotion policy to the batch.
    let mut doc = Document::try_from(batch.as_raw_document())
        .map_err(|error| Exception::throw_message(ctx, &format!("invalid server reply: {error}")))?;
    if matches!(kind, ReplyKind::ChangeStream) {
        if let Ok(cursor) = doc.get_document_mut("cursor") {
            for field in ["firstBatch", "nextBatch"] {
                if let Ok(events) = cursor.get_array_mut(field) {
                    events.iter_mut().for_each(promote_event_longs);
                }
            }
        }
    }
    conv.document_to_js(&doc)
}

fn promote_event_longs(value: &mut Bson) {
    // All integers in the inclusive range [-2^53, 2^53] convert exactly.
    const EXACT_LIMIT: i64 = 1 << 53;
    match value {
        Bson::Int64(number) if (-EXACT_LIMIT..=EXACT_LIMIT).contains(number) => {
            *value = Bson::Double(*number as f64);
        }
        Bson::Document(doc) => doc.iter_mut().for_each(|(_, value)| promote_event_longs(value)),
        Bson::Array(items) => items.iter_mut().for_each(promote_event_longs),
        Bson::JavaScriptCodeWithScope(value) => {
            value.scope.iter_mut().for_each(|(_, value)| promote_event_longs(value))
        }
        _ => {}
    }
}

fn drive_with_signal<'js, T>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    signal: &Value<'js>,
    future: impl Future<Output = Result<T, MongoError>>,
) -> JsResult<T> {
    let Some(signal) = signal.as_object() else { return drive(ctx, conv, future) };
    // A cancelled cursor-producing future needs the driver runtime during drop.
    let _runtime = runtime().enter();
    crate::scheduler::wait_with_signal(ctx, signal, future)?
        .map_err(|error| super::throw_driver_error(ctx, conv, error))
}

#[derive(Default)]
pub(crate) struct CursorOptions<'js> {
    pub cursor_type: Option<CursorType>,
    pub batch_size: Option<u32>,
    pub max_time: Option<Duration>,
    pub comment: Option<Value<'js>>,
    pub signal: Option<Value<'js>>,
}

/// Open a cursor-producing command and read its first batch. Follow-up
/// getMores reuse the driver cursor that owns these options.
pub(crate) fn cursor_open<'js>(request: Request<'js>, options: CursorOptions<'js>) -> JsResult<OpenedCursor<'js>> {
    let Request { client, database, document, operation, session, selection } = request;
    let ctx = document.ctx();
    let conv = Conv::new(ctx)?;
    let db = client_for(ctx, client)?.database(&database);
    let command = conv.to_raw_document(&document)?;
    let criteria = selection_criteria(ctx, &conv, selection)?;
    let CursorOptions { cursor_type, batch_size, max_time, comment, signal } = options;
    let comment = comment.as_ref().map(|value| conv.to_bson_value(value)).transpose()?;
    let signal = signal.unwrap_or_else(|| Value::new_undefined(ctx.clone()));

    macro_rules! configure {
        ($action:expr) => {{
            let mut action = $action.shell_retryable_read(operation.retries_cursor_read());
            if let Some(criteria) = criteria.clone() {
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

    let (driver, first) = match session {
        Some(sid) => {
            let (cursor, first) = with_session(ctx, sid, |session| {
                drive_with_signal(ctx, &conv, &signal, async {
                    let mut cursor =
                        configure!(db.run_raw_cursor_command(command)).session(&mut *session).batch().await?;
                    let first = cursor.stream(session).next().await.transpose()?;
                    Ok((cursor, first))
                })
            })?;
            (DriverCursor::WithSession { cursor, session: sid }, first)
        }
        None => {
            let (cursor, first) = drive_with_signal(ctx, &conv, &signal, async {
                let mut cursor = configure!(db.run_raw_cursor_command(command)).batch().await?;
                let first = cursor.next().await.transpose()?;
                Ok((cursor, first))
            })?;
            (DriverCursor::Implicit(cursor), first)
        }
    };

    let reply_kind = match operation {
        Operation::ClientBulkWrite => ReplyKind::ClientBulkWrite,
        Operation::ChangeStream => ReplyKind::ChangeStream,
        _ => ReplyKind::Cursor,
    };
    let entry = CursorEntry { driver, reply_kind };
    // Keep driver resources in the Tokio context if decoding the first
    // batch fails and the cursor must be dropped here.
    let first_batch = match first.as_ref().map(|batch| batch_to_js(ctx, &conv, batch, reply_kind)).transpose() {
        Ok(first_batch) => first_batch,
        Err(error) => {
            drop_cursor(entry);
            return Err(error);
        }
    };
    let handle = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = CursorId(state.new_id());
        state.cursors.insert(id, Slot::Available(entry));
        id
    });
    Ok(OpenedCursor { handle: Pending::new(handle, cursor_close), first_batch })
}

/// Fetch a server batch. None means exhaustion; an empty tailable batch
/// is represented by a reply with zero documents.
pub(crate) fn cursor_more<'js>(ctx: &Ctx<'js>, handle: CursorId, signal: Value<'js>) -> JsResult<Option<Value<'js>>> {
    let conv = Conv::new(ctx)?;
    let Some(mut entry) = STATE.with(|s| s.borrow_mut().cursors.get_mut(&handle).and_then(Slot::checkout)) else {
        return Ok(None);
    };
    let result = match &mut entry.driver {
        DriverCursor::Implicit(cursor) => {
            drive_with_signal(ctx, &conv, &signal, async { cursor.next().await.transpose() })
        }
        DriverCursor::WithSession { cursor, session } => with_session(ctx, *session, |session| {
            drive_with_signal(ctx, &conv, &signal, async { cursor.stream(session).next().await.transpose() })
        }),
    };
    let reply = result
        .and_then(|batch| batch.as_ref().map(|batch| batch_to_js(ctx, &conv, batch, entry.reply_kind)).transpose());
    let keep = matches!(reply, Ok(Some(_)));
    if let Some(entry) = STATE.with(|state| handles::complete(&mut state.borrow_mut().cursors, &handle, entry, keep)) {
        drop_cursor(entry);
    }
    reply
}

pub(crate) fn cursor_close(handle: CursorId) {
    if let Some(entry) = STATE.with(|state| handles::close(&mut state.borrow_mut().cursors, &handle)) {
        drop_cursor(entry);
    }
}

/// Close an opened cursor before returning to the shell.
pub(crate) fn cursor_kill(ctx: &Ctx<'_>, handle: CursorId) -> JsResult<()> {
    let conv = Conv::new(ctx)?;
    let Some(mut entry) = STATE.with(|state| handles::close(&mut state.borrow_mut().cursors, &handle)) else {
        return Ok(());
    };
    let result = match &mut entry.driver {
        DriverCursor::Implicit(cursor) => drive(ctx, &conv, cursor.shell_close()),
        DriverCursor::WithSession { cursor, session } => {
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
