//! MongoDB connection preparation and handle publication.

use crate::errors;
use crate::errors::ErrorClass;
use std::sync::{Arc, Mutex};

use mongodb::{
    bson,
    error::Error as MongoError,
    event::{sdam::SdamEvent, EventHandler},
    options::{ClientOptions, DriverInfo, ServerApi, ServerApiVersion},
    Client,
};
use rquickjs::{Ctx, Exception, Object, Result as JsResult, Value};

use super::{
    block_on, cursors::CursorEntry, drive, drop_driver_resource, handles::Pending, opt_object, runtime,
    throw_driver_error, throw_interrupted, ClientId, CursorId, Registry, STATE,
};
use crate::{convert::Conv, js::nullish, mongo::topology::Topology};

pub(super) struct ClientEntry {
    pub(super) client: Client,
    pub(super) prompt_topology: Arc<Mutex<Option<Topology>>>,
    pub(super) cursors: Registry<CursorId, CursorEntry>,
    pub(super) cursor_operations: usize,
}

pub(crate) struct ConnectionInfo<'js> {
    pub client: Pending<ClientId>,
    pub hosts: Vec<String>,
    pub default_database: Option<String>,
    pub write_concern: Option<Value<'js>>,
}

struct DriverUri {
    uri: String,
    tls: crate::tls::UriOptions,
    database: Option<String>,
    negative_write_count: Option<i32>,
}

pub(crate) fn connect<'js>(ctx: &Ctx<'js>, uri: &str, api: &Value<'js>) -> JsResult<ConnectionInfo<'js>> {
    let conv = Conv::new(ctx)?;
    let DriverUri { uri, tls, database, negative_write_count } = prepare_uri(ctx, uri)?;
    let mut options = match block_on(async { ClientOptions::parse(&uri).await }).map_err(|_| throw_interrupted(ctx))? {
        Ok(options) => options,
        Err(error) => return Err(uri_parse_error(ctx, &conv, &uri, error)),
    };
    options.app_name.get_or_insert_with(|| crate::connection_string::DEFAULT_APP_NAME.to_owned());
    options.driver_info =
        Some(DriverInfo::builder().name("mongo-sh").version(env!("CARGO_PKG_VERSION").to_owned()).build());
    let prompt_topology = Arc::new(Mutex::new(None));
    let monitored_topology = prompt_topology.clone();
    options.sdam_event_handler = Some(EventHandler::callback(move |event| {
        if let SdamEvent::TopologyDescriptionChanged(change) = event {
            let topology = Topology::from_monitor(&change.new_description);
            if let Ok(mut current) = monitored_topology.lock() {
                *current = topology;
            }
        }
    }));
    crate::tls::apply(&mut options, &tls).map_err(|message| crate::errors::driver::tls_setup_error(ctx, &message))?;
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
    let default_database = database.or_else(|| options.default_database.clone());
    let write_concern = options
        .write_concern
        .as_ref()
        .map(|concern| {
            let document = bson::to_document(concern)
                .map_err(|error| Exception::throw_type(ctx, &format!("Invalid writeConcern: {error}")))?;
            conv.document_to_js(&document)
        })
        .transpose()?;
    let write_concern = if let Some(w) = negative_write_count {
        let concern = match write_concern {
            Some(concern) => concern.get::<Object>()?,
            None => Object::new(ctx.clone())?,
        };
        concern.set("w", w)?;
        Some(concern.into_value())
    } else {
        write_concern
    };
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
        s.clients
            .insert(id, ClientEntry { client, prompt_topology, cursors: Registry::default(), cursor_operations: 0 });
        id
    });
    Ok(ConnectionInfo { client: Pending::new(id, client_close), hosts, default_database, write_concern })
}

fn prepare_uri(ctx: &Ctx<'_>, input: &str) -> JsResult<DriverUri> {
    let uri = input;
    if let Ok(conn) = crate::connection_string::ConnString::parse(uri) {
        let mut tls = None;
        for (key, value) in
            conn.parameters().filter(|(key, _)| key.eq_ignore_ascii_case("tls") || key.eq_ignore_ascii_case("ssl"))
        {
            if !matches!(value, "true" | "false") {
                return Err(errors::thrown(
                    ctx,
                    ErrorClass::MongoParseError,
                    format!("{key} must be either \"true\" or \"false\""),
                ));
            }
            if tls.is_some_and(|earlier| earlier != value) {
                return Err(errors::thrown(
                    ctx,
                    ErrorClass::MongoParseError,
                    "All values of tls/ssl must be the same.",
                ));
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
                    return Err(errors::thrown(
                        ctx,
                        ErrorClass::MongoAPIError,
                        format!("The 'tlsInsecure' option cannot be used with the '{key}' option"),
                    ));
                }
            }
        }
    }
    // The driver does not take tlsAllowInvalidHostnames and tlsCRLFile with
    // rustls; they are handled with the rest of TLS in crate::tls.
    let (mut uri, tls_options) = crate::tls::take_uri_options(uri)
        .map_err(|message| errors::thrown(ctx, ErrorClass::MongoInvalidArgumentError, message))?;
    let mut database = None;
    let mut negative_write_count = None;
    if let Ok(mut conn) = crate::connection_string::ConnString::parse(&uri) {
        for key in ["appName", "writeConcern", "compressors", "replicaSet"] {
            if conn.get(key) == Some("") {
                let message = format!("URI option \"{key}\" cannot be specified with no value");
                return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
            }
        }
        if normalize_compressors(ctx, &mut conn)? {
            uri = conn.to_uri();
        }
        if let Some(value) = conn.get("writeConcern") {
            let value = crate::connection_string::percent_decode(value);
            if value != "majority" {
                return Err(errors::thrown(
                    ctx,
                    ErrorClass::MongoParseError,
                    format!("Invalid WriteConcern cannot parse: {value:?}"),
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
        // The driver validates the URI database before connecting. Keep the
        // original name for the shell's validation after the connection.
        let database_name = conn.database();
        if database_name.contains(['/', '\\', ' ', '"', '$', '\0']) {
            if conn.username.is_some() && !conn.has("authSource") {
                conn.set("authSource", &crate::connection_string::percent_encode(&database_name));
            }
            conn.clear_database();
            database = Some(database_name);
            uri = conn.to_uri();
        }
        // The driver cannot represent these options. Keep them on the shell
        // connection so it can expose the tags and send the write concern.
        if conn.has("readPreferenceTags") && !conn.has("readPreference") {
            conn.remove("readPreferenceTags");
            uri = conn.to_uri();
        }
        negative_write_count = conn.get("w").and_then(|value| value.parse::<i32>().ok()).filter(|w| *w < 0);
        if negative_write_count.is_some() {
            conn.remove("w");
            uri = conn.to_uri();
        }
    }
    Ok(DriverUri { uri, tls: tls_options, database, negative_write_count })
}

fn normalize_compressors(ctx: &Ctx<'_>, conn: &mut crate::connection_string::ConnString) -> JsResult<bool> {
    let Some(value) = conn.get("compressors") else { return Ok(false) };
    if conn.parameters().filter(|(key, _)| key.eq_ignore_ascii_case("compressors")).count() > 1 {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoParseError,
            "repeated options are not allowed in the connection string",
        ));
    }
    let value = crate::connection_string::percent_decode(value);
    let mut selected = Vec::new();
    for name in value.split(',') {
        match name {
            "none" => continue,
            "snappy" | "zlib" | "zstd" => {
                if !selected.contains(&name) {
                    selected.push(name);
                }
            }
            _ => {
                return Err(errors::thrown(
                    ctx,
                    ErrorClass::MongoInvalidArgumentError,
                    format!("{name} is not a valid compression mechanism. Must be one of: none,snappy,zlib,zstd."),
                ))
            }
        }
    }
    if selected.is_empty() {
        conn.remove("compressors");
    } else {
        conn.set("compressors", &selected.join(","));
    }
    Ok(true)
}

fn uri_parse_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, uri: &str, error: MongoError) -> rquickjs::Error {
    let mongodb::error::ErrorKind::InvalidArgument { message, .. } = error.kind.as_ref() else {
        return throw_driver_error(ctx, conv, error);
    };
    let conn = crate::connection_string::ConnString::parse(uri).ok();
    let option = |name| conn.as_ref().and_then(|conn| conn.get(name)).map(crate::connection_string::percent_decode);
    let mut class = ErrorClass::MongoParseError;
    let text = if message.starts_with("invalid server address ")
        && message.rsplit_once(", got ").is_some_and(|(_, port)| port.parse::<u16>() == Ok(0))
    {
        "Invalid port (zero) with hostname".into()
    } else if let Some(address) =
        message.strip_prefix("invalid server address ").and_then(|message| message.split_once(": the port"))
    {
        class = ErrorClass::MongoRuntimeError;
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
        class = ErrorClass::MongoInvalidArgumentError;
        format!("Invalid read preference mode {:?}", option("readPreference").unwrap_or_default())
    } else if let Some(mechanism) = message.strip_prefix("invalid mechanism string: ") {
        format!("authMechanism one of MONGODB-AWS,DEFAULT,GSSAPI,PLAIN,SCRAM-SHA-1,SCRAM-SHA-256,MONGODB-X509,MONGODB-OIDC, got {mechanism}")
    } else if message.starts_with("each entry in authMechanismProperties") {
        "Each entry in authMechanismProperties must be a colon-separated key-value pair".into()
    } else if message == "cannot specify replicaSet with loadBalanced=true" {
        "loadBalanced option not supported with a replicaSet option".into()
    } else {
        message.clone()
    };
    crate::errors::raise(ctx, class, (text,))
}

pub(crate) fn client_close(id: ClientId) {
    let Some(ClientEntry { client, cursors, cursor_operations, .. }) =
        STATE.with(|state| state.borrow_mut().clients.remove(&id))
    else {
        return;
    };
    drop_driver_resource(cursors);
    if cursor_operations == 0 {
        shutdown_client(client);
    } else {
        // A callback invoked by a cursor operation can close its own client.
        // The driver can finish closing once that operation releases its handle.
        runtime().spawn(async move { client.shutdown().await });
    }
}

fn shutdown_client(client: Client) {
    let _ = block_on(async { client.shutdown().await });
}

fn conn_string_result<'js>(ctx: &Ctx<'js>, conn: &crate::connection_string::ConnString) -> JsResult<Object<'js>> {
    let out = Object::new(ctx.clone())?;
    out.set("uri", conn.to_uri())?;
    out.set("redacted", conn.to_redacted())?;
    out.set("__normalized", true)?;
    Ok(out)
}

/// Expand the address for `new Mongo(...)` and `connect(...)`.
pub(crate) fn normalize_uri<'js>(ctx: &Ctx<'js>, address: String) -> JsResult<Object<'js>> {
    use crate::connection_string::{AddressError, ConnString};
    let conn = ConnString::from_address(&address, None, None).map_err(|error| match error {
        AddressError::Parse(message) => errors::thrown(ctx, ErrorClass::MongoParseError, message),
        AddressError::InvalidInput(message) => crate::errors::invalid(ctx, message),
    })?;
    conn_string_result(ctx, &conn)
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
            return Err(errors::thrown(ctx, ErrorClass::MongoParseError, message));
        }
        conn.set("authMechanism", &name);
    }

    let external = conn.get("authSource").map(crate::connection_string::percent_decode).as_deref() == Some("$external");
    if conn.get("authMechanism").is_some_and(|name| name.eq_ignore_ascii_case("MONGODB-X509")) {
        if !external {
            return Err(errors::thrown(
                ctx,
                ErrorClass::MongoParseError,
                "authMechanism MONGODB-X509 requires an authSource of '$external'",
            ));
        }
        if conn.password.as_deref().is_some_and(|password| !password.is_empty()) {
            return Err(errors::thrown(
                ctx,
                ErrorClass::MongoAPIError,
                "Password not allowed for mechanism MONGODB-X509",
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
