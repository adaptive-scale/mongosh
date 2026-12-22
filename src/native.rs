//! Blocking MongoDB driver operations and process helpers used by the shell.
//!
//! The shell runs on one thread. Driver operations block it until the Tokio
//! runtime returns a result or the user interrupts the operation.

use std::{
    cell::RefCell,
    collections::HashMap,
    future::{Future, IntoFuture},
    time::Duration,
};

use deadline::{run_until, Deadline};
use futures_util::future::join_all;
use handles::{Completion, Registry};
use mongodb::{bson, error::Error as MongoError, Client, ClientSession, Database};
use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult, Value};

use crate::{
    command::Request,
    convert::Conv,
    errors::{self, ErrorClass},
    js::Builtin,
    mongo::preferences::driver::{parse_read_preference, selection_criteria},
};

mod change_stream;
mod connection;
mod cursors;
mod deadline;
mod handles;
mod process;
mod runtime;
mod sessions;

pub(crate) use connection::{client_close, connect, normalize_uri, with_credentials};
pub(crate) use cursors::{
    cursor_client_is_open, cursor_close, cursor_kill, cursor_more, cursor_open, cursor_session_ended, CursorOptions,
};
pub(crate) use deadline::TimeoutError;
pub(crate) use handles::{ClientId, CursorId, SessionId};
pub(crate) use process::*;
#[cfg(unix)]
pub(crate) use runtime::restore_terminal_on_termination;
pub(crate) use runtime::{block_on, WasInterrupted};
pub(crate) use runtime::{
    clear_interrupt, evaluation_in_progress, install_interrupt_handler, interrupt_requested, runtime, Evaluating,
};
pub(crate) use sessions::{
    advance_cluster_time, advance_operation_time, finish_transaction, session_end, session_start, session_state,
    start_transaction, OperationTimeUpdate, SessionTime, TransactionEnd,
};

#[derive(Default)]
struct State {
    next_id: u32,
    clients: HashMap<ClientId, connection::ClientEntry>,
    sessions: Registry<SessionId, ClientSession>,
}

impl State {
    fn new_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Release driver handles when the shell leaves its execution scope.
pub(crate) struct DriverScope;

impl Drop for DriverScope {
    fn drop(&mut self) {
        shutdown();
    }
}

/// End the server work this shell started and drop its driver handles.
fn shutdown() {
    // An unreachable server must not hold up the exit.
    const CLEANUP_LIMIT: Duration = Duration::from_secs(2);
    let (mut sessions, mut clients) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        (std::mem::take(&mut s.sessions), std::mem::take(&mut s.clients))
    });
    if sessions.is_empty() && clients.is_empty() {
        return;
    }
    // Dropping a handle only schedules its cleanup, and the process would
    // exit before that runs.
    let cleanup = async { tokio::time::timeout(CLEANUP_LIMIT, end_server_work(&mut sessions, &mut clients)).await };
    let _ = runtime().block_on(cleanup);
    drop_driver_resource((clients, sessions));
}

async fn end_server_work(
    sessions: &mut Registry<SessionId, ClientSession>,
    clients: &mut HashMap<ClientId, connection::ClientEntry>,
) {
    // The driver answers locally for a session without an open transaction.
    join_all(sessions.available_mut().map(|session| session.abort_transaction().into_future())).await;
    for client in clients.values_mut() {
        cursors::close_all(client.cursors.available_mut(), sessions).await;
    }
}

fn drop_driver_resource(resource: impl Sized) {
    // Driver Drop implementations can schedule their asynchronous cleanup.
    let _runtime = runtime().enter();
    drop(resource);
}

// --------------------------------------------------------------------
// Argument helpers
// --------------------------------------------------------------------

fn opt_object<'js>(value: &Value<'js>) -> Option<Object<'js>> {
    value.as_object().cloned()
}

fn opt_number<'js>(obj: &Object<'js>, key: &str) -> JsResult<Option<f64>> {
    let v: Value = obj.get(key)?;
    Ok(v.as_number())
}

fn client_for<'js>(ctx: &Ctx<'js>, id: ClientId) -> JsResult<Client> {
    STATE
        .with(|s| s.borrow().clients.get(&id).map(|entry| entry.client.clone()))
        .ok_or_else(|| Exception::throw_message(ctx, "This connection has been closed"))
}

pub(crate) fn prompt_topology(id: ClientId) -> Option<crate::mongo::topology::Topology> {
    STATE.with(|state| {
        let state = state.borrow();
        let topology = state.clients.get(&id)?.prompt_topology.lock().ok()?.clone();
        topology
    })
}

fn with_session<T>(
    ctx: &Ctx<'_>,
    id: SessionId,
    operation: impl FnOnce(&mut ClientSession) -> JsResult<T>,
) -> JsResult<T> {
    let Some(mut session) = STATE.with(|state| state.borrow_mut().sessions.checkout(id)) else {
        if STATE.with(|state| state.borrow().sessions.is_active(id)) {
            return Err(Exception::throw_message(ctx, "Cannot use a session while another operation is in progress"));
        }
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoExpiredSessionError,
            "Use of expired sessions is not permitted",
        ));
    };
    let result = operation(&mut session);
    let release = STATE.with(|state| state.borrow_mut().sessions.complete(id, session, Completion::Restore));
    if let Some(session) = release {
        drop_driver_resource(session);
    }
    result
}

// --------------------------------------------------------------------
// Errors
// --------------------------------------------------------------------

/// Turn a driver error into the shell error mongosh users expect.
fn throw_driver_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, err: MongoError) -> rquickjs::Error {
    match crate::errors::driver::translate(ctx, conv, &err) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

pub(crate) fn throw_interrupted(ctx: &Ctx<'_>) -> rquickjs::Error {
    match crate::errors::interrupted(ctx.clone()) {
        Ok(value) => {
            // QuickJS owns the active context and recognizes this Error as an
            // interruption while unwinding JavaScript catch/finally blocks.
            unsafe { rquickjs::qjs::JS_SetUncatchableError(ctx.as_raw().as_ptr(), value.as_raw()) };
            ctx.throw(value.into_value())
        }
        Err(e) => e,
    }
}

/// Run a driver future and map both failure modes to JS exceptions.
fn drive<'js, T, F>(ctx: &Ctx<'js>, conv: &Conv<'js>, fut: F) -> JsResult<T>
where
    F: Future<Output = Result<T, MongoError>>,
{
    match block_on(fut) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(throw_driver_error(ctx, conv, err)),
        Err(WasInterrupted) => Err(throw_interrupted(ctx)),
    }
}

// --------------------------------------------------------------------
// Connections and commands
// --------------------------------------------------------------------

fn command_document<'js>(conv: &Conv<'js>, document: &Value<'js>) -> JsResult<bson::RawDocumentBuf> {
    let command = conv.to_raw_document(document)?;
    // Both driver command paths append the database from the request.
    if command.get("$db").ok().flatten().is_none() {
        return Ok(command);
    }
    let mut without_db = bson::RawDocumentBuf::new();
    for field in &command {
        let (key, value) = field.map_err(|error| Exception::throw_message(document.ctx(), &error.to_string()))?;
        if key != "$db" {
            without_db.append_ref(key, value);
        }
    }
    Ok(without_db)
}

fn prepare_driver_command<'js>(request: &Request<'js>) -> JsResult<(Conv<'js>, Database, bson::RawDocumentBuf)> {
    let ctx = request.document.ctx();
    let conv = Conv::new(ctx)?.with_decoding(request.execution.decoding);
    let database = client_for(ctx, request.client)?.database(&request.database);
    let command = command_document(&conv, &request.document)?;
    Ok((conv, database, command))
}

pub(crate) fn run_command(request: Request<'_>) -> JsResult<Value<'_>> {
    let (conv, db, mut command) = prepare_driver_command(&request)?;
    let Request { document, operation, session, selection, execution, .. } = request;
    let ctx = document.ctx();
    let deadline = execution.timeout.map(Deadline::after);
    if let Some(deadline) = deadline {
        command = deadline.limit_command(&command).map_err(|error| throw_driver_error(ctx, &conv, error))?;
    }
    let insert = matches!(command.iter().next(), Some(Ok(("insert", _))));
    let retryable = operation.retries_write(&command);
    let retryable_read = operation.retries_read(&command);
    // Node's BSON serializer uses a 17 MiB command buffer.
    const INSERT_BUFFER_SIZE: usize = 17 * 1024 * 1024;
    if insert && command.as_bytes().len() > INSERT_BUFFER_SIZE {
        let overflow_offset = insert_overflow_offset(&command, INSERT_BUFFER_SIZE);
        let message = format!(
            "The value of \"offset\" is out of range. It must be >= 0 && <= {INSERT_BUFFER_SIZE}. Received {overflow_offset}"
        );
        let constructor: Constructor = Builtin::RangeError.get(ctx)?;
        let error: Object = constructor.construct((message,))?;
        error.set("code", "ERR_OUT_OF_RANGE")?;
        return Err(ctx.throw(error.into_value()));
    }
    let mut action = db.run_raw_command(command).shell_retryable_write(retryable).shell_retryable_read(retryable_read);
    if let Some(criteria) = selection_criteria(ctx, &conv, selection)? {
        action = action.selection_criteria(criteria);
    }
    let reply = match session {
        Some(id) => with_session(ctx, id, |session| {
            drive(ctx, &conv, run_until(deadline, async { action.session(session).await }))
        })?,
        None => drive(ctx, &conv, run_until(deadline, async { action.await }))?,
    };
    crate::errors::driver::check_write_concern(ctx, &reply)?;
    conv.document_to_js(&reply)
}

fn insert_overflow_offset(command: &bson::RawDocument, capacity: usize) -> usize {
    // The string write fills the buffer. A following element writes the type
    // byte and tries to start its key after the string terminator.
    if let Ok(documents) = command.get_array("documents") {
        for document in documents.into_iter().filter_map(|value| value.ok()?.as_document()) {
            let mut fields = document.iter().peekable();
            while let Some(field) = fields.next() {
                if let Ok((_, bson::RawBsonRef::String(text))) = field {
                    let start = text.as_ptr().addr() - command.as_bytes().as_ptr().addr();
                    if start < capacity && text.len() >= capacity - start && fields.peek().is_some() {
                        return capacity + 2;
                    }
                }
            }
        }
    }
    capacity + std::mem::size_of::<i32>()
}

/// Size in bytes of a document's BSON encoding.
pub(crate) fn bson_size<'js>(_ctx: &Ctx<'js>, document: &Value<'js>) -> JsResult<f64> {
    crate::convert::encoded_size(document, true).map(|size| size as f64)
}
