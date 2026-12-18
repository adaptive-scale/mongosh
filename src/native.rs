//! Blocking MongoDB driver operations and process helpers used by the shell.
//!
//! The shell runs on one thread. Driver operations block it until the Tokio
//! runtime returns a result or the user interrupts the operation.

use std::{
    cell::RefCell,
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::Duration,
};

use mongodb::{
    bson::{self, Bson, Document},
    error::{Error as MongoError, ErrorKind},
    options::{
        ClientOptions, ReadPreference, ReadPreferenceOptions, SelectionCriteria, ServerApi, ServerApiVersion, TagSet,
    },
    Client, ClientSession,
};
use rquickjs::{Array, Ctx, Exception, Object, Result as JsResult, Value};
use tokio::sync::Notify;

use crate::{convert::Conv, js::nullish};

mod cursors;
mod handles;
mod process;
mod sessions;

use cursors::CursorEntry;
pub(crate) use cursors::{cursor_close, cursor_more, cursor_open};
pub(crate) use handles::{ClientId, CursorId, SessionId};
pub(crate) use process::*;
pub(crate) use sessions::{
    session_advance, session_end, session_start, session_state, session_transaction, SessionTime, TransactionAction,
};

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
static INTERRUPT_NOTIFY: Notify = Notify::const_new();

pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("failed to start the async runtime")
    })
}

/// Ask the running evaluation to stop (Ctrl-C in the REPL).
pub fn request_interrupt() {
    INTERRUPTED.store(true, Ordering::SeqCst);
    INTERRUPT_NOTIFY.notify_waiters();
}

pub fn clear_interrupt() {
    INTERRUPTED.store(false, Ordering::SeqCst);
}

pub fn interrupt_requested() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

struct WasInterrupted;

/// Block the JS thread on a driver future, giving up early on Ctrl-C.
fn block_on<F: Future>(fut: F) -> Result<F::Output, WasInterrupted> {
    runtime().block_on(async {
        let interrupted = INTERRUPT_NOTIFY.notified();
        tokio::pin!(interrupted);
        // Register before checking the flag so a signal cannot slip between.
        interrupted.as_mut().enable();
        if interrupt_requested() {
            return Err(WasInterrupted);
        }
        tokio::select! {
            biased;
            _ = &mut interrupted => Err(WasInterrupted),
            out = fut => Ok(out),
        }
    })
}

#[derive(Default)]
struct State {
    next_id: u32,
    clients: HashMap<ClientId, Client>,
    cursors: HashMap<CursorId, CursorEntry>,
    sessions: HashMap<SessionId, ClientSession>,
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

/// Drop every driver handle. Called before the process exits so cursors and
/// sessions are released while the runtime is still alive.
pub fn shutdown() {
    let (cursors, sessions, clients) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        (std::mem::take(&mut s.cursors), std::mem::take(&mut s.sessions), std::mem::take(&mut s.clients))
    });
    let _guard = runtime().enter();
    drop(cursors);
    drop(sessions);
    drop(clients);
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
        .with(|s| s.borrow().clients.get(&id).cloned())
        .ok_or_else(|| Exception::throw_message(ctx, "This connection has been closed"))
}

fn with_session<T>(
    ctx: &Ctx<'_>,
    id: SessionId,
    operation: impl FnOnce(&mut ClientSession) -> JsResult<T>,
) -> JsResult<T> {
    let mut session = STATE
        .with(|state| state.borrow_mut().sessions.remove(&id))
        .ok_or_else(|| Exception::throw_message(ctx, "Cannot use a session that has ended"))?;
    let result = operation(&mut session);
    STATE.with(|state| state.borrow_mut().sessions.insert(id, session));
    result
}

// --------------------------------------------------------------------
// Errors
// --------------------------------------------------------------------

/// Turn a driver error into the shell error mongosh users expect.
fn throw_driver_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, err: MongoError) -> rquickjs::Error {
    match driver_error_value(ctx, conv, &err) {
        Ok(value) => ctx.throw(value),
        Err(e) => e,
    }
}

fn driver_error_value<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, err: &MongoError) -> JsResult<Value<'js>> {
    let info = Object::new(ctx.clone())?;
    let kind = match err.kind.as_ref() {
        ErrorKind::Command(cmd) => {
            info.set("code", cmd.code)?;
            info.set("codeName", cmd.code_name.as_str())?;
            info.set("message", cmd.message.as_str())?;
            "command"
        }
        ErrorKind::Authentication { .. } => "authentication",
        ErrorKind::ServerSelection { .. } => "serverSelection",
        ErrorKind::Io(_) | ErrorKind::ConnectionPoolCleared { .. } => "network",
        ErrorKind::DnsResolve { .. } => "dns",
        ErrorKind::InvalidArgument { message, .. } => {
            info.set("message", message.as_str())?;
            "invalidArgument"
        }
        ErrorKind::Transaction { .. } => "transaction",
        ErrorKind::InvalidTlsConfig { .. } => "tls",
        _ => "other",
    };
    info.set("kind", kind)?;
    if !info.contains_key("message")? {
        info.set("message", err.kind.to_string())?;
    }
    let labels = Array::new(ctx.clone())?;
    for (i, label) in err.labels().iter().enumerate() {
        labels.set(i, label.as_str())?;
    }
    info.set("errorLabels", labels)?;
    if let Some(raw) = err.server_response() {
        if let Ok(doc) = Document::try_from(raw.as_ref()) {
            info.set("response", conv.document_to_js(&doc)?)?;
        }
    }
    crate::errors::driver_error(ctx.clone(), info).map(Object::into_value)
}

/// Throw a translated error for failures found before the driver is involved.
fn throw_error_kind<'js>(ctx: &Ctx<'js>, kind: &str, message: &str) -> rquickjs::Error {
    let error = (|| -> JsResult<Object<'js>> {
        let info = Object::new(ctx.clone())?;
        info.set("kind", kind)?;
        info.set("message", message)?;
        info.set("errorLabels", Array::new(ctx.clone())?)?;
        crate::errors::driver_error(ctx.clone(), info)
    })();
    match error {
        Ok(value) => ctx.throw(value.into_value()),
        Err(e) => e,
    }
}

fn throw_interrupted(ctx: &Ctx<'_>) -> rquickjs::Error {
    match crate::errors::interrupted(ctx.clone()) {
        Ok(value) => ctx.throw(value.into_value()),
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
// Option parsing
// --------------------------------------------------------------------

fn parse_read_preference<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    value: &Value<'js>,
) -> JsResult<Option<SelectionCriteria>> {
    let Some(obj) = opt_object(value) else { return Ok(None) };
    let mode: Value = obj.get("mode")?;
    let Some(mode) = mode.as_string() else { return Ok(None) };
    let mode = mode.to_string()?;

    let mut tag_sets: Option<Vec<TagSet>> = None;
    for key in ["tagSet", "tags", "tagSets"] {
        let raw: Value = obj.get(key)?;
        if let Some(arr) = raw.as_array() {
            let mut sets = Vec::new();
            for i in 0..arr.len() {
                let item: Value = arr.get(i)?;
                let doc = conv.to_document(&item)?;
                sets.push(doc.into_iter().map(|(k, v)| (k, bson_to_plain_string(&v))).collect::<TagSet>());
            }
            tag_sets = Some(sets);
            break;
        }
    }
    let max_staleness = opt_number(&obj, "maxStalenessSeconds")?.filter(|n| *n > 0.0).map(Duration::from_secs_f64);
    let options = if tag_sets.is_some() || max_staleness.is_some() {
        Some(ReadPreferenceOptions::builder().tag_sets(tag_sets).max_staleness(max_staleness).build())
    } else {
        None
    };
    let pref = match mode.as_str() {
        "primary" => ReadPreference::Primary,
        "primaryPreferred" => ReadPreference::PrimaryPreferred { options },
        "secondary" => ReadPreference::Secondary { options },
        "secondaryPreferred" => ReadPreference::SecondaryPreferred { options },
        "nearest" => ReadPreference::Nearest { options },
        other => return Err(Exception::throw_type(ctx, &format!("Invalid read preference mode \"{other}\""))),
    };
    Ok(Some(SelectionCriteria::ReadPreference(pref)))
}

fn bson_to_plain_string(value: &Bson) -> String {
    match value {
        Bson::String(s) => s.clone(),
        other => other.to_string(),
    }
}

struct CommandOpts {
    session: Option<SessionId>,
    criteria: Option<SelectionCriteria>,
}

fn parse_command_opts<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, value: &Value<'js>) -> JsResult<CommandOpts> {
    let Some(obj) = opt_object(value) else {
        return Ok(CommandOpts { session: None, criteria: None });
    };
    let session = obj.get("session")?;
    let read_pref: Value = obj.get("readPreference")?;
    Ok(CommandOpts { session, criteria: parse_read_preference(ctx, conv, &read_pref)? })
}

// --------------------------------------------------------------------
// Connections and commands
// --------------------------------------------------------------------

pub(crate) struct ConnectionInfo<'js> {
    pub id: ClientId,
    pub hosts: Vec<String>,
    pub default_database: Option<String>,
    pub write_concern: Option<Value<'js>>,
}

pub(crate) fn connect<'js>(ctx: &Ctx<'js>, uri: &str, api: &Value<'js>) -> JsResult<ConnectionInfo<'js>> {
    let conv = Conv::new(ctx)?;
    // The driver does not take tlsAllowInvalidHostnames and tlsCRLFile with
    // rustls; they are handled with the rest of TLS in crate::tls.
    let (uri, tls_options) =
        crate::tls::take_uri_options(uri).map_err(|message| throw_error_kind(ctx, "invalidArgument", &message))?;
    let mut options = drive(ctx, &conv, async { ClientOptions::parse(&uri).await })?;
    crate::tls::apply(&mut options, &tls_options).map_err(|message| throw_error_kind(ctx, "tlsSetup", &message))?;
    if let Some(api) = opt_object(api) {
        let version: String = api.get("version")?;
        if version != "1" {
            return Err(Exception::throw_type(
                ctx,
                &format!("Invalid server API version={version}; must be in the following enum: [\"1\"]"),
            ));
        }
        let strict: Value = api.get("strict")?;
        let deprecation_errors: Value = api.get("deprecationErrors")?;
        let mut server_api = ServerApi::builder().version(ServerApiVersion::V1).build();
        server_api.strict = strict.as_bool();
        server_api.deprecation_errors = deprecation_errors.as_bool();
        options.server_api = Some(server_api);
    }
    let hosts = options.hosts.iter().map(ToString::to_string).collect();
    let default_database = options.default_database.clone();
    let write_concern = options
        .write_concern
        .as_ref()
        .map(|concern| {
            let document = bson::to_document(concern)
                .map_err(|error| Exception::throw_type(ctx, &format!("Invalid writeConcern: {error}")))?;
            conv.document_to_js(&document)
        })
        .transpose()?;
    let client = {
        let _guard = runtime().enter();
        Client::with_options(options)
    };
    let client = match client {
        Ok(client) => client,
        Err(err) => return Err(throw_driver_error(ctx, &conv, err)),
    };
    // Authenticate before publishing a handle. A failed constructor or login
    // must not change the shell's current connection or retain an unused pool.
    let admin = client.database("admin");
    if let Err(error) = drive(ctx, &conv, async { admin.run_command(bson::doc! { "ping": 1 }).await }) {
        shutdown_client(client);
        return Err(error);
    }
    let id = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let id = ClientId(s.new_id());
        s.clients.insert(id, client);
        id
    });
    Ok(ConnectionInfo { id, hosts, default_database, write_concern })
}

pub(crate) fn client_close(id: ClientId) {
    let client = STATE.with(|state| state.borrow_mut().clients.remove(&id));
    if let Some(client) = client {
        shutdown_client(client);
    }
}

fn shutdown_client(client: Client) {
    let _ = block_on(async { client.shutdown().await });
}

pub(crate) fn run_command<'js>(
    ctx: &Ctx<'js>,
    client: ClientId,
    database: &str,
    command: &Value<'js>,
    options: &Object<'js>,
) -> JsResult<Value<'js>> {
    let conv = Conv::new(ctx)?;
    let db = client_for(ctx, client)?.database(database);
    let command = conv.to_document(command)?;
    let options = parse_command_opts(ctx, &conv, options.as_value())?;
    let mut action = db.run_command(command);
    if let Some(criteria) = options.criteria {
        action = action.selection_criteria(criteria);
    }
    let reply = match options.session {
        Some(id) => with_session(ctx, id, |session| drive(ctx, &conv, async { action.session(session).await }))?,
        None => drive(ctx, &conv, async { action.await })?,
    };
    conv.document_to_js(&reply)
}

fn conn_string_result<'js>(ctx: &Ctx<'js>, conn: &crate::connection_string::ConnString) -> JsResult<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set("uri", conn.to_uri())?;
    out.set("redacted", conn.to_redacted())?;
    out.set("__normalized", true)?;
    Ok(out)
}

/// Applies the same rules as the command line to a db address or URI, for
/// `new Mongo(...)` and `connect(...)`.
pub(crate) fn normalize_uri<'js>(ctx: &Ctx<'js>, address: String) -> JsResult<Object<'js>> {
    let cli =
        crate::cli::Cli { connection: if address.is_empty() { None } else { Some(address) }, ..Default::default() };
    match crate::cli::build_conn_string(&cli) {
        Ok(conn) => conn_string_result(ctx, &conn),
        Err(message) => {
            let message = message.trim_start_matches("MongoshInvalidInputError: [COMMON-10001] ");
            let error = crate::errors::construct(ctx, "MongoshInvalidInputError", (message, "COMMON-10001"))?;
            Err(ctx.throw(error.into_value()))
        }
    }
}

/// A string sets a credential, null clears it, and undefined leaves it alone.
pub(crate) fn with_credentials<'js>(ctx: &Ctx<'js>, uri: &str, changes: &Object<'js>) -> JsResult<Object<'js>> {
    let mut conn =
        crate::connection_string::ConnString::parse(uri).map_err(|message| Exception::throw_message(ctx, &message))?;
    let username: Value = changes.get("username")?;
    if !username.is_undefined() {
        conn.username = credential_text(username)?;
        if conn.username.is_none() {
            conn.password = None;
        }
    }
    let password: Value = changes.get("password")?;
    if !password.is_undefined() {
        conn.password = credential_text(password)?;
    }
    for key in ["authSource", "authMechanism"] {
        let value: Value = changes.get(key)?;
        if crate::js::truthy(&value)? {
            let text = value.get::<rquickjs::Coerced<String>>()?.0;
            conn.set(key, &crate::connection_string::encode_param(&text));
        } else if key == "authSource" && conn.username.is_none() {
            conn.remove(key);
        }
    }
    conn_string_result(ctx, &conn)
}

fn credential_text(value: Value<'_>) -> JsResult<Option<String>> {
    if nullish(&value) {
        Ok(None)
    } else {
        Ok(Some(value.get::<rquickjs::Coerced<String>>()?.0))
    }
}

// --------------------------------------------------------------------
// Sessions and transactions
// --------------------------------------------------------------------

// --------------------------------------------------------------------
// BSON helpers
// --------------------------------------------------------------------

/// Size in bytes of a document's BSON encoding.
pub(crate) fn bson_size<'js>(ctx: &Ctx<'js>, document: &Value<'js>) -> JsResult<f64> {
    let conv = Conv::new(ctx)?;
    let doc = conv.to_document(document)?;
    match bson::to_vec(&doc) {
        Ok(bytes) => Ok(bytes.len() as f64),
        Err(err) => Err(Exception::throw_message(ctx, &err.to_string())),
    }
}

// --------------------------------------------------------------------
// Process and I/O helpers
// --------------------------------------------------------------------
