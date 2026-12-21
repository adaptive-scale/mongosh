//! Blocking MongoDB driver operations and process helpers used by the shell.
//!
//! The shell runs on one thread. Driver operations block it until the Tokio
//! runtime returns a result or the user interrupts the operation.

use std::{cell::RefCell, collections::HashMap, future::Future, time::Duration};

use mongodb::{
    bson::{self, Bson},
    error::Error as MongoError,
    options::{
        ClientOptions, HedgedReadOptions, ReadPreference, ReadPreferenceOptions, SelectionCriteria, ServerApi,
        ServerApiVersion, TagSet,
    },
    Client, ClientSession,
};
use rquickjs::{Constructor, Ctx, Exception, Object, Result as JsResult, Value};

use crate::{convert::Conv, js::nullish};

mod cursors;
mod handles;
mod process;
mod runtime;
mod sessions;

use cursors::CursorEntry;
pub(crate) use cursors::{cursor_close, cursor_kill, cursor_more, cursor_open};
pub(crate) use handles::{ClientId, CursorId, SessionId};
pub(crate) use process::*;
use runtime::{block_on, WasInterrupted};
pub(crate) use runtime::{clear_interrupt, interrupt_requested, request_interrupt, runtime};
pub(crate) use sessions::{
    session_advance, session_end, session_start, session_state, session_transaction, SessionTime, TransactionAction,
};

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
    match crate::errors::driver::translate(ctx, conv, &err) {
        Ok(error) => ctx.throw(error.into_value()),
        Err(error) => error,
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
    if let Ok(conn) = crate::connection_string::ConnString::parse(uri) {
        let mut tls = None;
        for (key, value) in
            conn.parameters().filter(|(key, _)| key.eq_ignore_ascii_case("tls") || key.eq_ignore_ascii_case("ssl"))
        {
            if !matches!(value, "true" | "false") {
                return Err(crate::errors::raise(
                    ctx,
                    "MongoParseError",
                    (format!("{key} must be either \"true\" or \"false\""),),
                ));
            }
            if tls.is_some_and(|earlier| earlier != value) {
                return Err(crate::errors::raise(ctx, "MongoParseError", ("All values of tls/ssl must be the same.",)));
            }
            tls = Some(value);
        }
        if conn.has("tlsInsecure") {
            for key in [
                "tlsAllowInvalidCertificates",
                "tlsAllowInvalidHostnames",
                "tlsDisableCertificateRevocationCheck",
                "tlsDisableOCSPEndpointCheck",
            ] {
                if conn.has(key) {
                    return Err(crate::errors::raise(
                        ctx,
                        "MongoAPIError",
                        (format!("The 'tlsInsecure' option cannot be used with the '{key}' option"),),
                    ));
                }
            }
        }
    }
    // The driver does not take tlsAllowInvalidHostnames and tlsCRLFile with
    // rustls; they are handled with the rest of TLS in crate::tls.
    let (mut uri, tls_options) = crate::tls::take_uri_options(uri)
        .map_err(|message| crate::errors::raise(ctx, "MongoInvalidArgumentError", (message,)))?;
    if let Ok(mut conn) = crate::connection_string::ConnString::parse(&uri) {
        for key in ["appName", "writeConcern"] {
            if conn.get(key) == Some("") {
                let message = format!("URI option \"{key}\" cannot be specified with no value");
                return Err(crate::errors::raise(ctx, "MongoAPIError", (message,)));
            }
        }
        if let Some(value) = conn.get("writeConcern") {
            let value = crate::connection_string::percent_decode(value);
            if value != "majority" {
                return Err(crate::errors::raise(
                    ctx,
                    "MongoParseError",
                    (format!("Invalid WriteConcern cannot parse: {value:?}"),),
                ));
            }
            conn.remove("writeConcern");
            conn.set("w", "majority");
            uri = conn.to_uri();
        }
        if conn.get("authMechanism").is_some_and(|mechanism| mechanism.eq_ignore_ascii_case("DEFAULT")) {
            // Omitting the mechanism uses the driver's standard negotiation.
            conn.remove("authMechanism");
            uri = conn.to_uri();
        }
    }
    let mut options = match block_on(async { ClientOptions::parse(&uri).await }).map_err(|_| throw_interrupted(ctx))? {
        Ok(options) => options,
        Err(error) => return Err(uri_parse_error(ctx, &conv, &uri, error)),
    };
    options.app_name.get_or_insert_with(|| crate::connection_string::DEFAULT_APP_NAME.to_owned());
    crate::tls::apply(&mut options, &tls_options)
        .map_err(|message| crate::errors::driver::tls_setup_error(ctx, &message))?;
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

fn uri_parse_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, uri: &str, error: MongoError) -> rquickjs::Error {
    let mongodb::error::ErrorKind::InvalidArgument { message, .. } = error.kind.as_ref() else {
        return throw_driver_error(ctx, conv, error);
    };
    let conn = crate::connection_string::ConnString::parse(uri).ok();
    let option = |name| conn.as_ref().and_then(|conn| conn.get(name)).map(crate::connection_string::percent_decode);
    let mut class = "MongoParseError";
    let text = if let Some(address) =
        message.strip_prefix("invalid server address ").and_then(|message| message.split_once(": the port"))
    {
        class = "MongoRuntimeError";
        format!("Unable to parse {} with URL", address.0)
    } else if message == "a port cannot be specified with 'mongodb+srv'" {
        "mongodb+srv URI cannot have port number".into()
    } else if let Some(name) = message.strip_suffix(" is an invalid option") {
        format!("option {name} is not supported")
    } else if let Some((key, _)) =
        message.strip_prefix("connection string `").and_then(|message| message.split_once('`'))
    {
        const OPTIONS: &[&str] = &[
            "connectTimeoutMS",
            "serverSelectionTimeoutMS",
            "socketTimeoutMS",
            "heartbeatFrequencyMS",
            "waitQueueTimeoutMS",
            "maxPoolSize",
            "minPoolSize",
            "maxIdleTimeMS",
            "maxConnecting",
            "directConnection",
            "loadBalanced",
            "retryReads",
            "retryWrites",
            "tlsInsecure",
            "tlsAllowInvalidCertificates",
            "tlsAllowInvalidHostnames",
        ];
        let canonical = OPTIONS.iter().copied().find(|name| name.eq_ignore_ascii_case(key)).unwrap_or(key);
        if message.ends_with("must be a boolean") {
            format!("{canonical} must be either \"true\" or \"false\"")
        } else if message.ends_with("integer") && option(canonical).is_some_and(|value| value.parse::<i64>().is_err()) {
            format!("Expected {canonical} to be stringified int value, got: {}", option(canonical).unwrap_or_default())
        } else {
            message.clone()
        }
    } else if message.ends_with(" is not a valid read preference") {
        class = "MongoInvalidArgumentError";
        format!("Invalid read preference mode {:?}", option("readPreference").unwrap_or_default())
    } else if let Some(mechanism) = message.strip_prefix("invalid mechanism string: ") {
        format!("authMechanism one of MONGODB-AWS,DEFAULT,GSSAPI,PLAIN,SCRAM-SHA-1,SCRAM-SHA-256,MONGODB-X509,MONGODB-OIDC, got {mechanism}")
    } else if message == "cannot specify replicaSet with loadBalanced=true" {
        "loadBalanced option not supported with a replicaSet option".into()
    } else {
        message.clone()
    };
    crate::errors::raise(ctx, class, (text,))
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
    let mut command = conv.to_document(command)?;
    // The driver adds the destination database to the wire command.
    command.remove("$db");
    let insert = command.keys().next().is_some_and(|name| name == "insert");
    let retryable =
        options.get::<_, Value>("collectionWrite")?.as_bool() == Some(true) && retryable_collection_write(&command);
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
    let options = parse_command_opts(ctx, &conv, options.as_value())?;
    let mut action = db.run_raw_command(command).shell_retryable_write(retryable);
    if let Some(criteria) = options.criteria {
        action = action.selection_criteria(criteria);
    }
    let reply = match options.session {
        Some(id) => with_session(ctx, id, |session| drive(ctx, &conv, async { action.session(session).await }))?,
        None => drive(ctx, &conv, async { action.await })?,
    };
    conv.document_to_js(&reply)
}

fn retryable_collection_write(command: &bson::Document) -> bool {
    if matches!(
        command.get_document("writeConcern").ok().and_then(|concern| concern.get("w")),
        Some(Bson::Int32(0) | Bson::Int64(0) | Bson::Double(0.0))
    ) {
        return false;
    }
    match command.keys().next().map(String::as_str) {
        Some("insert" | "findAndModify") => true,
        Some("update") => command.get_array("updates").is_ok_and(|updates| {
            updates
                .iter()
                .all(|update| update.as_document().is_some_and(|doc| doc.get_bool("multi").ok() != Some(true)))
        }),
        Some("delete") => command.get_array("deletes").is_ok_and(|deletes| {
            deletes.iter().all(|delete| delete.as_document().is_some_and(|doc| doc.get_i32("limit").ok() == Some(1)))
        }),
        _ => false,
    }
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
    if address == "mongodb://" || address == "mongodb+srv://" {
        return Err(crate::errors::raise(
            ctx,
            "MongoParseError",
            (format!("Protocol and host list are required in {address:?}"),),
        ));
    }
    let explicit_app_name = crate::connection_string::ConnString::parse(&address).is_ok_and(|conn| conn.has("appName"));
    let cli =
        crate::cli::Cli { connection: if address.is_empty() { None } else { Some(address) }, ..Default::default() };
    match crate::cli::build_conn_string(&cli) {
        Ok(mut conn) => {
            if !explicit_app_name {
                conn.remove("appName");
            }
            conn_string_result(ctx, &conn)
        }
        Err(message) => {
            if message.starts_with("Protocol and host list are required in ") {
                return Err(crate::errors::raise(ctx, "MongoParseError", (message,)));
            }
            let message = message.trim_start_matches("MongoshInvalidInputError: [COMMON-10001] ");
            Err(crate::errors::invalid(ctx, message))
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
    let source: Value = changes.get("authSource")?;
    if source.is_null() {
        conn.remove("authSource");
        conn.remove("authMechanism");
        conn.remove("authMechanismProperties");
        return conn_string_result(ctx, &conn);
    }
    if !source.is_undefined() {
        let source = source.get::<rquickjs::Coerced<String>>()?.0;
        conn.set("authSource", &crate::connection_string::encode_param(&source));
    }

    let mechanism: Value = changes.get("authMechanism")?;
    if crate::js::truthy(&mechanism)? {
        const MECHANISMS: &[&str] = &[
            "MONGODB-AWS",
            "DEFAULT",
            "GSSAPI",
            "PLAIN",
            "SCRAM-SHA-1",
            "SCRAM-SHA-256",
            "MONGODB-X509",
            "MONGODB-OIDC",
        ];
        let supplied = mechanism.get::<rquickjs::Coerced<String>>()?.0;
        let name = supplied.to_ascii_uppercase();
        if !MECHANISMS.contains(&name.as_str()) {
            let message = format!("authMechanism one of {}, got {supplied}", MECHANISMS.join(","));
            return Err(crate::errors::raise(ctx, "MongoParseError", (message,)));
        }
        conn.set("authMechanism", &name);
    }

    let external = conn.get("authSource").map(crate::connection_string::percent_decode).as_deref() == Some("$external");
    if conn.get("authMechanism").is_some_and(|name| name.eq_ignore_ascii_case("MONGODB-X509")) {
        if !external {
            return Err(crate::errors::raise(
                ctx,
                "MongoParseError",
                ("authMechanism MONGODB-X509 requires an authSource of '$external'",),
            ));
        }
        if conn.password.as_deref().is_some_and(|password| !password.is_empty()) {
            return Err(crate::errors::raise(
                ctx,
                "MongoAPIError",
                ("Password not allowed for mechanism MONGODB-X509",),
            ));
        }
        conn.password = None;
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
