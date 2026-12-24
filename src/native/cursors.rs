//! Driver cursor ownership and batched reads.

use std::{future::Future, rc::Rc, time::Duration};

use futures_util::{future::join_all, StreamExt};
use mongodb::{
    bson::{Bson, RawDocument, RawDocumentBuf},
    error::Error as MongoError,
    options::{CursorType, SelectionCriteria},
    raw_batch_cursor::{RawBatch, RawBatchCursor, SessionRawBatchCursor},
    ClientSession, Database,
};
use rquickjs::{Ctx, Result as JsResult, Value};

use super::{
    change_stream::{self, ResumePoint},
    drive, drop_driver_resource, prepare_driver_command,
    registry::{Completion, Pending, Registry},
    run_until, selection_criteria, with_session, ClientId, CursorId, Deadline, Operation, Request, SessionId, STATE,
};
use crate::{
    convert::{Conv, CursorReply, Decoding},
    errors::{self, ErrorClass},
};

enum DriverCursor {
    Implicit(RawBatchCursor),
    WithSession(SessionRawBatchCursor),
}

impl DriverCursor {
    async fn next_batch(&mut self, session: Option<&mut ClientSession>) -> Result<Option<RawBatch>, MongoError> {
        match (self, session) {
            (Self::Implicit(cursor), _) => cursor.next().await.transpose(),
            (Self::WithSession(cursor), Some(session)) => cursor.stream(session).next().await.transpose(),
            (Self::WithSession(_), None) => unreachable!("the cursor was opened with its session"),
        }
    }

    async fn close(&mut self, session: Option<&mut ClientSession>) -> Result<(), MongoError> {
        match (self, session) {
            (Self::Implicit(cursor), _) => cursor.shell_close().await,
            (Self::WithSession(cursor), Some(session)) => cursor.shell_close(session).await,
            // A cursor can outlive its session. Its driver drop still releases the cursor.
            (Self::WithSession(_), None) => Ok(()),
        }
    }
}

/// A command that opens a server cursor, with the options for its getMores.
struct CursorSource {
    db: Database,
    command: RawDocumentBuf,
    retryable: bool,
    criteria: Option<SelectionCriteria>,
    cursor_type: Option<CursorType>,
    batch_size: Option<u32>,
    max_time: Option<Duration>,
    comment: Option<Bson>,
}

impl CursorSource {
    async fn open(
        &self,
        command: &RawDocument,
        session: Option<&mut ClientSession>,
    ) -> Result<(DriverCursor, Option<RawBatch>), MongoError> {
        let mut action = self.db.run_raw_cursor_command(command.to_owned());
        if self.retryable {
            action = action.shell_retryable_read();
        }
        if let Some(criteria) = self.criteria.clone() {
            action = action.selection_criteria(criteria);
        }
        if let Some(cursor_type) = self.cursor_type {
            action = action.cursor_type(cursor_type);
        }
        if let Some(size) = self.batch_size {
            action = action.batch_size(size);
        }
        if let Some(time) = self.max_time {
            action = action.max_time(time);
        }
        if let Some(comment) = self.comment.clone() {
            action = action.comment(comment);
        }
        match session {
            Some(session) => {
                let mut cursor = DriverCursor::WithSession(action.session(&mut *session).batch().await?);
                let first = cursor.next_batch(Some(session)).await?;
                Ok((cursor, first))
            }
            None => {
                let mut cursor = DriverCursor::Implicit(action.batch().await?);
                let first = cursor.next_batch(None).await?;
                Ok((cursor, first))
            }
        }
    }
}

struct ChangeStream {
    source: CursorSource,
    position: ResumePoint,
}

pub(super) struct CursorEntry {
    driver: DriverCursor,
    session: Option<SessionId>,
    reply_kind: CursorReply,
    stream: Option<ChangeStream>,
    decoding: Decoding,
    timeout: Option<CursorTimeout>,
}

/// A tailable cursor waits for new documents indefinitely, so its timeout
/// covers each fetch. Any other cursor has to finish within one timeout.
#[derive(Clone, Copy)]
enum CursorTimeout {
    Fetch(Deadline),
    Lifetime(Deadline),
}

impl CursorTimeout {
    fn next_fetch(self) -> Deadline {
        match self {
            Self::Fetch(deadline) => deadline.renewed(),
            Self::Lifetime(deadline) => deadline,
        }
    }
}

impl CursorEntry {
    async fn next_batch(&mut self, mut session: Option<&mut ClientSession>) -> Result<Option<RawBatch>, MongoError> {
        let result = self.driver.next_batch(session.as_deref_mut()).await;
        let Some(ChangeStream { source, position }) = &mut self.stream else { return result };
        let batch = match result {
            Err(error) if change_stream::is_resumable(&error) => {
                let command = position.resume(&source.command)?;
                let (driver, first) = source.open(&command, session).await?;
                self.driver = driver;
                first
            }
            result => result?,
        };
        if let Some(batch) = &batch {
            position.advance(batch.as_raw_document());
        }
        Ok(batch)
    }
}

pub(crate) struct OpenedCursor<'js> {
    pub handle: Pending<CursorId>,
    pub first_batch: Option<Value<'js>>,
}

fn with_optional_session<T>(
    ctx: &Ctx<'_>,
    session: Option<SessionId>,
    operation: impl FnOnce(Option<&mut ClientSession>) -> JsResult<T>,
) -> JsResult<T> {
    match session {
        Some(id) => with_session(ctx, id, |session| operation(Some(session))),
        None => operation(None),
    }
}

/// A cursor operation in progress. It counts as a holder of the client's `in_use`.
struct CursorOperation {
    client: ClientId,
    _in_use: Rc<()>,
}

impl CursorOperation {
    fn begin(client: ClientId) -> Option<Self> {
        STATE.with(|state| {
            let in_use = state.borrow().clients.get(&client)?.in_use.clone();
            Some(Self { client, _in_use: in_use })
        })
    }

    fn check_connection(&self, ctx: &Ctx<'_>) -> JsResult<()> {
        if client_is_open(self.client) {
            Ok(())
        } else {
            Err(closed_connection(ctx))
        }
    }
}

fn client_is_open(client: ClientId) -> bool {
    STATE.with(|state| state.borrow().clients.contains_key(&client))
}

fn closed_connection(ctx: &Ctx<'_>) -> rquickjs::Error {
    errors::thrown(ctx, ErrorClass::MongoClientClosedError, "Operation interrupted because client was closed")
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
    let _runtime = crate::runtime::shared().enter();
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

fn check_write_concern<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, reply: &RawDocument) -> JsResult<()> {
    if !matches!(reply.get("writeConcernError"), Ok(Some(_))) {
        return Ok(());
    }
    let reply = reply.try_into().map_err(|error| super::throw_driver_error(ctx, conv, MongoError::from(error)))?;
    super::errors::check_write_concern(ctx, &reply)
}

/// Open a cursor-producing command and read its first batch. Follow-up
/// getMores reuse the driver cursor that owns these options.
pub(crate) fn cursor_open<'js>(request: Request<'js>, options: CursorOptions<'js>) -> JsResult<OpenedCursor<'js>> {
    let (conv, db, mut command) = prepare_driver_command(&request)?;
    let Request { client, document, operation, session, selection, execution, .. } = request;
    let ctx = document.ctx();
    let deadline = execution.timeout.map(Deadline::after);
    let criteria = selection_criteria(ctx, &conv, selection)?;
    let CursorOptions { cursor_type, batch_size, max_time, comment, signal } = options;
    if let Some(deadline) = deadline.filter(|_| !matches!(cursor_type, Some(CursorType::Tailable))) {
        command = deadline.limit_command(&command).map_err(|error| super::throw_driver_error(ctx, &conv, error))?;
    }
    let comment = comment.as_ref().map(|value| conv.to_bson_value(value)).transpose()?;
    let signal = signal.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let active = CursorOperation::begin(client).ok_or_else(|| closed_connection(ctx))?;

    let source = CursorSource {
        db,
        retryable: operation.retries_read(&command),
        command,
        criteria,
        cursor_type,
        batch_size,
        max_time,
        comment,
    };
    let (driver, first) = with_optional_session(ctx, session, |session| {
        drive_with_signal(ctx, &conv, &signal, &active, run_until(deadline, source.open(&source.command, session)))
    })?;

    let reply_kind = match operation {
        Operation::ClientBulkWrite => CursorReply::FullCommand,
        Operation::ChangeStream => CursorReply::ChangeStream,
        _ => CursorReply::Documents,
    };
    let stream = matches!(operation, Operation::ChangeStream).then(|| {
        let mut position = ResumePoint::default();
        if let Some(batch) = &first {
            position.advance(batch.as_raw_document());
        }
        ChangeStream { source, position }
    });
    let timeout = deadline.map(if cursor_type.is_some() { CursorTimeout::Fetch } else { CursorTimeout::Lifetime });
    let entry = CursorEntry { driver, session, reply_kind, stream, decoding: execution.decoding, timeout };
    let decode = |batch: &RawBatch| {
        // Client bulk writes collect these errors in their partial result.
        if !matches!(operation, Operation::ClientBulkWrite) {
            check_write_concern(ctx, &conv, batch.as_raw_document())?;
        }
        conv.decode_cursor_reply(batch.as_raw_document(), reply_kind)
    };
    let decoded = first.as_ref().map(decode).transpose();
    match decoded.and_then(|first_batch| active.check_connection(ctx).map(|()| first_batch)) {
        Ok(first_batch) => Ok(OpenedCursor { handle: register(client, entry), first_batch }),
        Err(error) => {
            // Driver resources must be dropped in the Tokio context.
            drop_driver_resource(entry);
            Err(error)
        }
    }
}

/// Keep a cursor with its connection, until it is closed.
fn register(client: ClientId, entry: CursorEntry) -> Pending<CursorId> {
    let handle = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let id = CursorId { client, id: state.new_id() };
        let client = state.clients.get_mut(&client).expect("connection checked before registering cursor");
        client.cursors.insert(id, entry);
        id
    });
    Pending::new(handle, cursor_close)
}

/// Whether the cursor belongs to an explicit session that has ended.
pub(crate) fn cursor_session_ended(handle: CursorId) -> bool {
    STATE.with(|state| {
        let state = state.borrow();
        let session = state.clients.get(&handle.client).and_then(|client| client.cursors.get(handle)?.session);
        session.is_some_and(|id| state.sessions.get(id).is_none() && !state.sessions.is_active(id))
    })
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
    let conv = conv.with_decoding(entry.decoding);
    let deadline = entry.timeout.map(CursorTimeout::next_fetch);
    let result = with_optional_session(ctx, entry.session, |session| {
        drive_with_signal(ctx, &conv, &signal, &active, run_until(deadline, entry.next_batch(session)))
    });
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
        match entry.session {
            None => implicit.push(entry.driver.close(None)),
            Some(session) => {
                let _ = entry.driver.close(sessions.get_mut(session)).await;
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
        let session = entry.session.filter(|id| STATE.with(|state| state.borrow().sessions.get(*id).is_some()));
        with_optional_session(ctx, session, |session| drive(ctx, &conv, entry.driver.close(session)))
    })();
    drop_driver_resource(entry);
    result
}
