//! Blocking MongoDB driver operations and process helpers used by the shell.
//!
//! The shell runs on one thread. Driver operations block it until the Tokio
//! runtime returns a result or the user interrupts the operation.

use std::{cell::RefCell, collections::HashMap, future::Future, time::Duration};

use mongodb::{
    bson::{self, Bson},
    error::Error as MongoError,
    options::{HedgedReadOptions, ReadPreference, ReadPreferenceOptions, SelectionCriteria, TagSet},
    Client, ClientSession,
};
use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult, Value};

use crate::{
    command::{Request, Selection},
    convert::Conv,
};

mod connection;
mod cursors;
mod handles;
mod process;
mod runtime;
mod sessions;

pub(crate) use connection::{client_close, connect, normalize_uri, with_credentials};
use cursors::CursorEntry;
pub(crate) use cursors::{cursor_close, cursor_kill, cursor_more, cursor_open, CursorOptions};
pub(crate) use handles::{ClientId, CursorId, SessionId};
pub(crate) use process::*;
pub(crate) use runtime::{block_on, WasInterrupted};
pub(crate) use runtime::{clear_interrupt, interrupt_requested, request_interrupt, runtime};
pub(crate) use sessions::{
    session_advance, session_end, session_start, session_state, session_transaction, SessionTime, TransactionAction,
};

#[derive(Default)]
struct State {
    next_id: u32,
    clients: HashMap<ClientId, Client>,
    cursors: HashMap<CursorId, CursorEntry>,
    sessions: HashMap<SessionId, Option<ClientSession>>,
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
    if cursors.is_empty() && sessions.is_empty() && clients.is_empty() {
        return;
    }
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

pub(crate) fn prompt_topology(id: ClientId) -> Option<crate::mongo::topology::Topology> {
    STATE.with(|state| {
        let state = state.borrow();
        let (kind, name, server) = state.clients.get(&id)?.shell_prompt_topology();
        crate::mongo::topology::Topology::from_monitor(kind, name, server)
    })
}

fn with_session<T>(
    ctx: &Ctx<'_>,
    id: SessionId,
    operation: impl FnOnce(&mut ClientSession) -> JsResult<T>,
) -> JsResult<T> {
    // Leave the slot in place while the driver borrows the session. A
    // re-entrant endSession removes the slot and prevents restoring it.
    let mut session = STATE
        .with(|state| state.borrow_mut().sessions.get_mut(&id).and_then(Option::take))
        .ok_or_else(|| Exception::throw_message(ctx, "Cannot use a session that has ended"))?;
    let result = operation(&mut session);
    let mut session = Some(session);
    STATE.with(|state| {
        if let Some(slot) = state.borrow_mut().sessions.get_mut(&id) {
            *slot = session.take();
        }
    });
    if session.is_some() {
        let _guard = runtime().enter();
        drop(session);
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
    let hedge = parse_hedge(ctx, conv, &obj, "MongoServerError")?;
    #[allow(deprecated)]
    let options = if tag_sets.is_some() || max_staleness.is_some() || hedge.is_some() {
        Some(ReadPreferenceOptions::builder().tag_sets(tag_sets).max_staleness(max_staleness).hedge(hedge).build())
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

pub(crate) fn validate_connection_hedge<'js>(ctx: &Ctx<'js>, preference: &Object<'js>) -> JsResult<()> {
    parse_hedge(ctx, &Conv::new(ctx)?, preference, "MongoServerSelectionError").map(|_| ())
}

fn parse_hedge<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    preference: &Object<'js>,
    class: &str,
) -> JsResult<Option<HedgedReadOptions>> {
    let hedge: Value = preference.get("hedge")?;
    if !crate::js::truthy(&hedge)? {
        return Ok(None);
    }
    // Keep the reference error class while validating the BSON shape locally.
    let invalid = |code, message: String| {
        let response = crate::js::object!(ctx; "code" => code);
        let error = crate::errors::construct(ctx, class, (message, response))?;
        error.set("code", code)?;
        Err(ctx.throw(error.into_value()))
    };
    let hedge = conv.to_bson_value(&hedge)?;
    let Bson::Document(hedge) = hedge else {
        return invalid(
            14,
            format!(
                "BSON field 'readPreference.hedge' is the wrong type '{}', expected type 'object'",
                hedge_type(&hedge),
            ),
        );
    };
    let mut enabled = None;
    for (field, value) in hedge {
        match (field.as_str(), value) {
            ("enabled", Bson::Boolean(value)) => enabled = Some(value),
            ("enabled", Bson::Null | Bson::Undefined) => {}
            ("enabled", value) => {
                return invalid(
                    14,
                    format!(
                        "BSON field 'readPreference.hedge.enabled' is the wrong type '{}', expected type 'bool'",
                        hedge_type(&value),
                    ),
                )
            }
            _ => return invalid(40415, format!("BSON field 'readPreference.hedge.{field}' is an unknown field.")),
        }
    }
    Ok(enabled.map(|value| HedgedReadOptions::builder().enabled(value).build()))
}

fn hedge_type(value: &Bson) -> &'static str {
    use bson::spec::ElementType;
    match value.element_type() {
        ElementType::Double => "double",
        ElementType::String => "string",
        ElementType::EmbeddedDocument => "object",
        ElementType::Array => "array",
        ElementType::Binary => "binData",
        ElementType::Undefined => "undefined",
        ElementType::ObjectId => "objectId",
        ElementType::Boolean => "bool",
        ElementType::DateTime => "date",
        ElementType::Null => "null",
        ElementType::RegularExpression => "regex",
        ElementType::DbPointer => "dbPointer",
        ElementType::JavaScriptCode => "javascript",
        ElementType::Symbol => "symbol",
        ElementType::JavaScriptCodeWithScope => "javascriptWithScope",
        ElementType::Int32 => "int",
        ElementType::Timestamp => "timestamp",
        ElementType::Int64 => "long",
        ElementType::Decimal128 => "decimal",
        ElementType::MinKey => "minKey",
        ElementType::MaxKey => "maxKey",
    }
}

fn bson_to_plain_string(value: &Bson) -> String {
    match value {
        Bson::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn selection_criteria<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    selection: Selection<'js>,
) -> JsResult<Option<SelectionCriteria>> {
    match selection {
        Selection::DriverDefault => Ok(None),
        Selection::Primary => Ok(Some(SelectionCriteria::ReadPreference(ReadPreference::Primary))),
        Selection::Explicit(value) => parse_read_preference(ctx, conv, &value),
    }
}

// --------------------------------------------------------------------
// Connections and commands
// --------------------------------------------------------------------

pub(crate) fn run_command(request: Request<'_>) -> JsResult<Value<'_>> {
    let Request { client, database, document, operation, session, selection } = request;
    let ctx = document.ctx();
    let conv = Conv::new(ctx)?;
    let db = client_for(ctx, client)?.database(&database);
    let mut command = conv.to_document(&document)?;
    // The driver adds the destination database to the wire command.
    command.remove("$db");
    let insert = command.keys().next().is_some_and(|name| name == "insert");
    let retryable = operation.retries_write(&command);
    let command =
        bson::RawDocumentBuf::try_from(&command).map_err(|error| throw_driver_error(ctx, &conv, error.into()))?;
    // Node's BSON serializer uses a 17 MiB command buffer.
    const INSERT_BUFFER_SIZE: usize = 17 * 1024 * 1024;
    if insert && command.as_bytes().len() > INSERT_BUFFER_SIZE {
        let overflow_offset = INSERT_BUFFER_SIZE + std::mem::size_of::<i32>();
        let message = format!(
            "The value of \"offset\" is out of range. It must be >= 0 && <= {INSERT_BUFFER_SIZE}. Received {overflow_offset}"
        );
        let constructor: Constructor = ctx.globals().get("RangeError")?;
        let error: Object = constructor.construct((message,))?;
        error.set("code", "ERR_OUT_OF_RANGE")?;
        return Err(ctx.throw(error.into_value()));
    }
    let mut action = db.run_raw_command(command).shell_retryable_write(retryable);
    if let Some(criteria) = selection_criteria(ctx, &conv, selection)? {
        action = action.selection_criteria(criteria);
    }
    let reply = match session {
        Some(id) => with_session(ctx, id, |session| drive(ctx, &conv, async { action.session(session).await }))?,
        None => drive(ctx, &conv, async { action.await })?,
    };
    conv.document_to_js(&reply)
}

/// Size in bytes of a document's BSON encoding.
pub(crate) fn bson_size<'js>(_ctx: &Ctx<'js>, document: &Value<'js>) -> JsResult<f64> {
    crate::convert::encoded_size(document).map(|size| size as f64)
}
