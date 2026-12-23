//! Blocking MongoDB driver operations used by the shell.
//!
//! The shell runs on one thread. Driver operations block it until the Tokio
//! runtime returns a result or the user interrupts the operation.

use std::{
    cell::RefCell,
    collections::HashMap,
    future::{Future, IntoFuture},
    rc::Rc,
    time::Duration,
};

use deadline::{run_until, Deadline, TimeoutError};
use futures_util::future::join_all;
use mongodb::{bson, error::Error as MongoError, Client, ClientSession, Database};
use read_preference::{parse_read_preference, selection_criteria};
use registry::{Completion, Registry};
use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult, Value};
use tokio::task::JoinHandle;

use crate::{
    convert::Conv,
    errors::{thrown, ErrorClass},
    js::Builtin,
};

mod change_stream;
mod connection;
mod cursors;
mod deadline;
mod encryption;
mod errors;
mod proxy;
mod read_preference;
mod registry;
mod request;
mod sessions;
mod topology;

pub(crate) use connection::{client_close, connect, normalize_uri, with_credentials, ConnectionInfo};
pub(crate) use cursors::{
    cursor_client_is_open, cursor_close, cursor_kill, cursor_more, cursor_open, cursor_session_ended, CursorOptions,
};
pub(crate) use encryption::{encryption_run, prepare_encryption, EncryptionOptions};
pub(crate) use errors::tls_setup_error;
pub(crate) use read_preference::{validate_connection_hedge, ReadPreferenceMode};
pub(crate) use registry::{ClientId, CursorId, SessionId};
pub(crate) use request::{Execution, Operation, Request, Selection};
pub(crate) use sessions::{
    advance_cluster_time, advance_operation_time, finish_transaction, session_end, session_start, session_state,
    start_transaction, EndedTransaction, OperationTimeUpdate, SessionTime, TransactionEnd,
};
pub(crate) use topology::{direct_display, is_mongos, Topology};

#[derive(Default)]
struct State {
    next_id: u32,
    clients: HashMap<ClientId, connection::ClientEntry>,
    sessions: Registry<SessionId, ClientSession>,
    /// Clients that finish closing in the background, with their `in_use`.
    closing: Vec<(Rc<()>, JoinHandle<()>)>,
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
pub(crate) struct DriverScope(());

impl DriverScope {
    pub(crate) fn enter() -> Self {
        crate::process::before_exit(shutdown);
        Self(())
    }
}

impl Drop for DriverScope {
    fn drop(&mut self) {
        shutdown();
    }
}

/// End the server work this shell started and drop its driver handles.
fn shutdown() {
    // An unreachable server must not hold up the exit.
    const CLEANUP_LIMIT: Duration = Duration::from_secs(2);
    let state = STATE.take();
    if state.sessions.is_empty() && state.clients.is_empty() && state.closing.is_empty() {
        return;
    }
    // Dropping a handle only schedules its cleanup, and the process would
    // exit before that runs.
    let cleanup = async { tokio::time::timeout(CLEANUP_LIMIT, end_server_work(state)).await };
    let _ = crate::runtime::shared().block_on(cleanup);
}

async fn end_server_work(state: State) {
    let State { mut clients, mut sessions, closing, .. } = state;
    // The driver answers locally for a session without an open transaction.
    join_all(sessions.available_mut().map(|session| session.abort_transaction().into_future())).await;
    for client in clients.values_mut() {
        cursors::close_all(client.cursors.available_mut(), &mut sessions).await;
    }
    // Cursors dropped earlier may still have to tell the server, and a client
    // waits for that when it shuts down. It also waits for operations in
    // progress. One that called back into the script to exit never finishes, so
    // its client is left alone.
    drop(sessions);
    let idle = |in_use: &Rc<()>| Rc::strong_count(in_use) == 1;
    let clients = clients.into_values().filter(|entry| idle(&entry.in_use)).map(|entry| {
        drop((entry.cursors, entry.encryption));
        entry.client.shutdown().into_future()
    });
    join_all(clients.collect::<Vec<_>>()).await;
    join_all(closing.into_iter().filter(|(in_use, _)| idle(in_use)).map(|(_, closing)| closing)).await;
}

fn drop_driver_resource(resource: impl Sized) {
    // Driver Drop implementations can schedule their asynchronous cleanup.
    let _runtime = crate::runtime::shared().enter();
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

pub(crate) fn prompt_topology(id: ClientId) -> Option<Topology> {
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
        return Err(thrown(ctx, ErrorClass::MongoExpiredSessionError, "Use of expired sessions is not permitted"));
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
    match errors::translate(ctx, conv, &err) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
    }
}

/// Run a driver future and map both failure modes to JS exceptions.
fn drive<'js, T, F>(ctx: &Ctx<'js>, conv: &Conv<'js>, fut: F) -> JsResult<T>
where
    F: Future<Output = Result<T, MongoError>>,
{
    match crate::runtime::block_on(fut) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(throw_driver_error(ctx, conv, err)),
        Err(crate::runtime::WasInterrupted) => Err(crate::runtime::throw_interrupted(ctx)),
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
    let retries_write = operation.retries_write(&command);
    let retries_read = operation.retries_read(&command);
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
    let mut action = db.run_raw_command(command);
    if retries_write {
        action = action.shell_retryable_write();
    } else if retries_read {
        action = action.shell_retryable_read();
    }
    if let Some(criteria) = selection_criteria(ctx, &conv, selection)? {
        action = action.selection_criteria(criteria);
    }
    let reply = match session {
        Some(id) => with_session(ctx, id, |session| {
            drive(ctx, &conv, run_until(deadline, async { action.session(session).await }))
        })?,
        None => drive(ctx, &conv, run_until(deadline, async { action.await }))?,
    };
    errors::check_write_concern(ctx, &reply)?;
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
    capacity + size_of::<i32>()
}
