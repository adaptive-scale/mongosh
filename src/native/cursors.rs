//! Driver cursor ownership and batched reads.

use std::{future::Future, time::Duration};

use futures_util::{future::join_all, StreamExt};
use mongodb::{
    error::Error as MongoError,
    options::CursorType,
    raw_batch_cursor::{RawBatchCursor, SessionRawBatchCursor},
    ClientSession,
};
use rquickjs::{Ctx, Result as JsResult, Value};

use super::{
    drive, drop_driver_resource,
    handles::{Completion, Pending, Registry},
    prepare_driver_command, runtime, selection_criteria, with_session, ClientId, CursorId, SessionId, STATE,
};
use crate::{
    command::{Operation, Request},
    convert::{Conv, CursorReply},
};

enum DriverCursor {
    Implicit(RawBatchCursor),
    WithSession { cursor: SessionRawBatchCursor, session: SessionId },
}

pub(super) struct CursorEntry {
    driver: DriverCursor,
    reply_kind: CursorReply,
}

pub(crate) struct OpenedCursor<'js> {
    pub handle: Pending<CursorId>,
    pub first_batch: Option<Value<'js>>,
}

struct CursorOperation(ClientId);

impl CursorOperation {
    fn begin(client: ClientId) -> Option<Self> {
        STATE.with(|state| {
            state.borrow_mut().clients.get_mut(&client)?.cursor_operations += 1;
            Some(Self(client))
        })
    }

    fn check_connection(&self, ctx: &Ctx<'_>) -> JsResult<()> {
        if client_is_open(self.0) {
            Ok(())
        } else {
            Err(closed_connection(ctx))
        }
    }
}

impl Drop for CursorOperation {
    fn drop(&mut self) {
        STATE.with(|state| {
            if let Some(client) = state.borrow_mut().clients.get_mut(&self.0) {
                client.cursor_operations -= 1;
            }
        });
    }
}

fn client_is_open(client: ClientId) -> bool {
    STATE.with(|state| state.borrow().clients.contains_key(&client))
}

fn closed_connection(ctx: &Ctx<'_>) -> rquickjs::Error {
    crate::errors::raise(ctx, "MongoClientClosedError", ("Operation interrupted because client was closed",))
}

pub(crate) fn cursor_client_is_open(handle: CursorId) -> bool {
    client_is_open(handle.client)
}

fn drive_with_signal<'js, T>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    signal: &Value<'js>,
    operation: &CursorOperation,
    future: impl Future<Output = Result<T, MongoError>>,
) -> JsResult<T> {
    let Some(signal) = signal.as_object() else { return drive(ctx, conv, future) };
    // A cancelled cursor-producing future needs the driver runtime during drop.
    let _runtime = runtime().enter();
    crate::scheduler::wait_with_signal(ctx, signal, || operation.check_connection(ctx), future)?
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
    let (conv, db, command) = prepare_driver_command(&request)?;
    let Request { client, document, operation, session, selection, .. } = request;
    let ctx = document.ctx();
    let criteria = selection_criteria(ctx, &conv, selection)?;
    let CursorOptions { cursor_type, batch_size, max_time, comment, signal } = options;
    let comment = comment.as_ref().map(|value| conv.to_bson_value(value)).transpose()?;
    let signal = signal.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let active = CursorOperation::begin(client).ok_or_else(|| closed_connection(ctx))?;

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
                drive_with_signal(ctx, &conv, &signal, &active, async {
                    let mut cursor =
                        configure!(db.run_raw_cursor_command(command)).session(&mut *session).batch().await?;
                    let first = cursor.stream(session).next().await.transpose()?;
                    Ok((cursor, first))
                })
            })?;
            (DriverCursor::WithSession { cursor, session: sid }, first)
        }
        None => {
            let (cursor, first) = drive_with_signal(ctx, &conv, &signal, &active, async {
                let mut cursor = configure!(db.run_raw_cursor_command(command)).batch().await?;
                let first = cursor.next().await.transpose()?;
                Ok((cursor, first))
            })?;
            (DriverCursor::Implicit(cursor), first)
        }
    };

    let reply_kind = match operation {
        Operation::ClientBulkWrite => CursorReply::FullCommand,
        Operation::ChangeStream => CursorReply::ChangeStream,
        _ => CursorReply::Documents,
    };
    let entry = CursorEntry { driver, reply_kind };
    // Keep driver resources in the Tokio context if the first batch reports a
    // failure or cannot be decoded and the cursor must be dropped here.
    let decoded = first.as_ref().map(|batch| {
        let reply = batch.as_raw_document();
        // Client bulk writes collect these errors in their partial result.
        if !matches!(operation, Operation::ClientBulkWrite) && matches!(reply.get("writeConcernError"), Ok(Some(_))) {
            let reply =
                reply.try_into().map_err(|error| super::throw_driver_error(ctx, &conv, MongoError::from(error)))?;
            crate::errors::driver::check_write_concern(ctx, &conv, &reply)?;
        }
        conv.decode_cursor_reply(reply, reply_kind)
    });
    let first_batch = match decoded.transpose() {
        Ok(first_batch) => first_batch,
        Err(error) => {
            drop_driver_resource(entry);
            return Err(error);
        }
    };
    if let Err(error) = active.check_connection(ctx) {
        drop_driver_resource(entry);
        return Err(error);
    }
    let handle = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = CursorId { client, id: state.new_id() };
        let client = state.clients.get_mut(&client).expect("connection checked before registering cursor");
        client.cursors.insert(id, entry);
        id
    });
    Ok(OpenedCursor { handle: Pending::new(handle, cursor_close), first_batch })
}

/// Fetch a server batch. None means exhaustion; an empty tailable batch
/// is represented by a reply with zero documents.
pub(crate) fn cursor_more<'js>(ctx: &Ctx<'js>, handle: CursorId, signal: Value<'js>) -> JsResult<Option<Value<'js>>> {
    let conv = Conv::new(ctx)?;
    let Some(active) = CursorOperation::begin(handle.client) else { return Ok(None) };
    let Some(mut entry) =
        STATE.with(|state| state.borrow_mut().clients.get_mut(&handle.client)?.cursors.checkout(handle))
    else {
        return Ok(None);
    };
    let result = match &mut entry.driver {
        DriverCursor::Implicit(cursor) => {
            drive_with_signal(ctx, &conv, &signal, &active, async { cursor.next().await.transpose() })
        }
        DriverCursor::WithSession { cursor, session } => with_session(ctx, *session, |session| {
            drive_with_signal(ctx, &conv, &signal, &active, async { cursor.stream(session).next().await.transpose() })
        }),
    };
    let reply = result.and_then(|batch| {
        batch.as_ref().map(|batch| conv.decode_cursor_reply(batch.as_raw_document(), entry.reply_kind)).transpose()
    });
    let completion = if matches!(reply, Ok(Some(_))) { Completion::Restore } else { Completion::Release };
    let released = STATE.with(|state| match state.borrow_mut().clients.get_mut(&handle.client) {
        Some(client) => client.cursors.complete(handle, entry, completion),
        None => Some(entry),
    });
    if let Some(entry) = released {
        drop_driver_resource(entry);
    }
    reply
}

fn remove_cursor(handle: CursorId) -> Option<CursorEntry> {
    STATE.try_with(|state| state.borrow_mut().clients.get_mut(&handle.client)?.cursors.close(handle)).ok().flatten()
}

pub(crate) fn cursor_close(handle: CursorId) {
    if let Some(entry) = remove_cursor(handle) {
        drop_driver_resource(entry);
    }
}

/// Close every cursor on the server when the shell exits.
pub(super) async fn close_all(
    cursors: impl Iterator<Item = &mut CursorEntry>,
    sessions: &mut Registry<SessionId, ClientSession>,
) {
    let mut implicit = Vec::new();
    for entry in cursors {
        match &mut entry.driver {
            DriverCursor::Implicit(cursor) => implicit.push(cursor.shell_close()),
            DriverCursor::WithSession { cursor, session } => {
                if let Some(session) = sessions.get_mut(*session) {
                    let _ = cursor.shell_close(session).await;
                }
            }
        }
    }
    join_all(implicit).await;
}

/// Close an opened cursor before returning to the shell.
pub(crate) fn cursor_kill(ctx: &Ctx<'_>, handle: CursorId) -> JsResult<()> {
    let Some(_active) = CursorOperation::begin(handle.client) else { return Ok(()) };
    let Some(mut entry) = remove_cursor(handle) else { return Ok(()) };
    let result = (|| {
        let conv = Conv::new(ctx)?;
        match &mut entry.driver {
            DriverCursor::Implicit(cursor) => drive(ctx, &conv, cursor.shell_close()),
            DriverCursor::WithSession { cursor, session }
                if STATE.with(|state| state.borrow().sessions.get(*session).is_some()) =>
            {
                with_session(ctx, *session, |session| drive(ctx, &conv, cursor.shell_close(session)))
            }
            // A cursor can outlive its session. Its driver drop still releases the cursor.
            DriverCursor::WithSession { .. } => Ok(()),
        }
    })();
    drop_driver_resource(entry);
    result
}
