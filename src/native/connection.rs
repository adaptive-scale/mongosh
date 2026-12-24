//! MongoDB connection preparation and handle publication.

use std::{
    rc::Rc,
    sync::{Arc, Mutex},
};

use mongodb::{
    bson,
    client_encryption::ClientEncryption,
    error::Error as MongoError,
    event::{sdam::SdamEvent, EventHandler},
    options::{ClientOptions, DriverInfo, ServerApi, ServerApiVersion, Tls},
    Client,
};
use rquickjs::{Ctx, Exception, Object, Result as JsResult, Value};

use super::{
    client_for,
    cursors::CursorEntry,
    drive, drop_driver_resource,
    encryption::{encrypted_client, EncryptionOptions},
    opt_object,
    registry::Pending,
    throw_driver_error, ClientId, CursorId, Registry, STATE,
};
use crate::{
    connection_string::{encode_param, percent_decode, percent_encode, ConnString, DEFAULT_APP_NAME},
    convert::Conv,
    errors::{self, ErrorClass},
    js::{nullish, object, truthy},
    native::Topology,
    runtime,
};

pub(super) struct ClientEntry {
    pub(super) client: Client,
    pub(super) prompt_topology: Arc<Mutex<Option<Topology>>>,
    pub(super) cursors: Registry<CursorId, CursorEntry>,
    /// For explicit encryption, from its first use.
    pub(super) encryption: Option<Rc<ClientEncryption>>,
    /// Held by every cursor operation in progress.
    pub(super) in_use: Rc<()>,
}

pub(crate) struct ConnectionInfo<'js> {
    pub client: Pending<ClientId>,
    pub hosts: Vec<String>,
    pub default_database: Option<String>,
    pub write_concern: Option<Object<'js>>,
}

#[cfg(test)]
impl ConnectionInfo<'_> {
    pub(crate) fn unregistered() -> Self {
        let client = Pending::new(ClientId::unregistered(), |_| {});
        Self { client, hosts: Vec::new(), default_database: None, write_concern: None }
    }
}

#[derive(Default)]
struct DriverUri {
    uri: String,
    /// The parts of `uri`, unless it is malformed.
    parsed: Option<ConnString>,
    tls: crate::tls::UriOptions,
    database: Option<String>,
    negative_write_count: Option<i32>,
}

pub(crate) fn connect<'js>(
    ctx: &Ctx<'js>,
    uri: &str,
    api: &Value<'js>,
    encryption: Option<&EncryptionOptions>,
) -> JsResult<ConnectionInfo<'js>> {
    let conv = Conv::new(ctx)?;
    let DriverUri { uri, parsed, tls, database, negative_write_count } = prepare_uri(ctx, uri)?;
    let mut options = runtime::block_on(async { ClientOptions::parse(&uri).await })
        .map_err(|_| runtime::throw_interrupted(ctx))?
        .map_err(|error| uri_parse_error(ctx, &conv, parsed.as_ref(), error))?;
    options.app_name.get_or_insert_with(|| DEFAULT_APP_NAME.to_owned());
    options.driver_info =
        Some(DriverInfo::builder().name("mongo-sh").version(env!("CARGO_PKG_VERSION").to_owned()).build());
    let prompt_topology = watch_topology(&mut options);
    prepare_sign_in(ctx, &mut options, parsed.as_ref())?;
    super::proxy::apply(&mut options);
    crate::tls::apply(&mut options, &tls).map_err(|message| super::errors::tls_setup_error(ctx, &message))?;
    if let Some(api) = opt_object(api) {
        options.server_api = Some(server_api(ctx, &api)?);
    }
    let hosts = options.hosts.iter().map(ToString::to_string).collect();
    let default_database = database.or_else(|| options.default_database.clone());
    let write_concern = connection_write_concern(ctx, &conv, &options, negative_write_count)?;
    let client = create_client(ctx, &conv, options, encryption)?;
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
        s.clients.insert(
            id,
            ClientEntry {
                client,
                prompt_topology,
                cursors: Registry::default(),
                encryption: None,
                in_use: Rc::new(()),
            },
        );
        id
    });
    Ok(ConnectionInfo { client: Pending::new(id, client_close), hosts, default_database, write_concern })
}

/// Keep the topology that the prompt shows up to date.
fn watch_topology(options: &mut ClientOptions) -> Arc<Mutex<Option<Topology>>> {
    let current = Arc::new(Mutex::new(None));
    let monitored = current.clone();
    options.sdam_event_handler = Some(EventHandler::callback(move |event| {
        if let SdamEvent::TopologyDescriptionChanged(change) = event {
            let topology = Topology::from_monitor(&change.new_description);
            if let Ok(mut current) = monitored.lock() {
                *current = topology;
            }
        }
    }));
    current
}

/// Let the user sign in with OpenID Connect, if the server asks for that.
fn prepare_sign_in(ctx: &Ctx<'_>, options: &mut ClientOptions, address: Option<&ConnString>) -> JsResult<()> {
    let Some(credential) = &mut options.credential else { return Ok(()) };
    let mut sign_in = crate::settings::oidc(ctx)?;
    if sign_in.trust_endpoint {
        sign_in.trusted_endpoints = address.map(ConnString::trusted_endpoints);
    }
    let ca_file = match &options.tls {
        Some(Tls::Enabled(tls)) => tls.ca_file_path.clone(),
        _ => None,
    };
    let settings = crate::tls::Settings { ca_file, ..Default::default() };
    crate::oidc::prepare(credential, sign_in, &settings)
        .map_err(|message| super::errors::tls_setup_error(ctx, &message))
}

fn create_client<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    options: ClientOptions,
    encryption: Option<&EncryptionOptions>,
) -> JsResult<Client> {
    let Some(encryption) = encryption.filter(|encryption| !encryption.explicit_only) else {
        let _guard = runtime::shared().enter();
        return Client::with_options(options).map_err(|error| throw_driver_error(ctx, conv, error));
    };
    let key_vault = encryption.key_vault_client.map(|id| client_for(ctx, id)).transpose()?;
    runtime::block_on(encrypted_client(options, encryption, key_vault))
        .map_err(|_| runtime::throw_interrupted(ctx))?
        .map_err(|error| error.throw(ctx, conv))
}

fn server_api(ctx: &Ctx<'_>, api: &Object<'_>) -> JsResult<ServerApi> {
    let version: String = api.get("version")?;
    if version != "1" {
        return Err(Exception::throw_type(
            ctx,
            &format!("Invalid server API version={version}; must be in the following enum: [\"1\"]"),
        ));
    }
    let mut server_api = ServerApi::builder().version(ServerApiVersion::V1).build();
    server_api.strict = api.get::<_, Value>("strict")?.as_bool();
    server_api.deprecation_errors = api.get::<_, Value>("deprecationErrors")?.as_bool();
    Ok(server_api)
}

/// The write concern in the connection string, including a negative `w` that the driver rejects.
fn connection_write_concern<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    options: &ClientOptions,
    negative_write_count: Option<i32>,
) -> JsResult<Option<Object<'js>>> {
    let mut wire = None;
    if let Some(concern) = &options.write_concern {
        let document = bson::to_document(concern)
            .map_err(|error| Exception::throw_type(ctx, &format!("Invalid writeConcern: {error}")))?;
        wire = Some(conv.document_to_js(&document)?.get::<Object>()?);
    }
    if let Some(w) = negative_write_count {
        let concern = match wire {
            Some(concern) => concern,
            None => Object::new(ctx.clone())?,
        };
        concern.set("w", w)?;
        wire = Some(concern);
    }
    Ok(wire)
}

/// Validate a connection string and take out what the driver cannot represent.
fn prepare_uri(ctx: &Ctx<'_>, input: &str) -> JsResult<DriverUri> {
    let Ok(mut parsed) = ConnString::parse(input) else {
        // The driver explains what is wrong with it.
        return Ok(DriverUri { uri: input.to_owned(), ..DriverUri::default() });
    };
    let original = parsed.clone();
    let conn = &mut parsed;
    check_tls_options(ctx, conn)?;
    let tls = crate::tls::take_uri_options(conn).map_err(|message| errors::argument(ctx, message))?;
    for key in ["appName", "writeConcern", "compressors", "replicaSet"] {
        if conn.get(key) == Some("") {
            let message = format!("URI option \"{key}\" cannot be specified with no value");
            return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
        }
    }
    normalize_compressors(ctx, conn)?;
    if let Some(value) = conn.get("writeConcern").map(percent_decode) {
        if value != "majority" {
            let message = format!("Invalid WriteConcern cannot parse: {value:?}");
            return Err(errors::thrown(ctx, ErrorClass::MongoParseError, message));
        }
        conn.remove("writeConcern");
        conn.set("w", "majority");
    }
    if conn.get("authMechanism").is_some_and(|mechanism| mechanism.eq_ignore_ascii_case("DEFAULT")) {
        // Omitting the mechanism uses the driver's standard negotiation.
        conn.remove("authMechanism");
    }
    let database = take_unusual_database(conn);
    // The driver cannot represent these options. Keep them on the shell
    // connection so it can expose the tags and send the write concern.
    if !conn.has("readPreference") {
        conn.remove("readPreferenceTags");
    }
    let negative_write_count = conn.get("w").and_then(|value| value.parse::<i32>().ok()).filter(|w| *w < 0);
    if negative_write_count.is_some() {
        conn.remove("w");
    }
    let uri = if parsed == original { input.to_owned() } else { parsed.to_uri() };
    Ok(DriverUri { uri, parsed: Some(parsed), tls, database, negative_write_count })
}

fn check_tls_options(ctx: &Ctx<'_>, conn: &ConnString) -> JsResult<()> {
    let mut tls = None;
    for (key, value) in
        conn.parameters().filter(|(key, _)| key.eq_ignore_ascii_case("tls") || key.eq_ignore_ascii_case("ssl"))
    {
        if !matches!(value, "true" | "false") {
            let message = format!("{key} must be either \"true\" or \"false\"");
            return Err(errors::thrown(ctx, ErrorClass::MongoParseError, message));
        }
        if tls.is_some_and(|earlier| earlier != value) {
            let message = "All values of tls/ssl must be the same.";
            return Err(errors::thrown(ctx, ErrorClass::MongoParseError, message));
        }
        tls = Some(value);
    }
    const EXCLUDED_BY_INSECURE: [&str; 4] = [
        "tlsAllowInvalidCertificates",
        "tlsAllowInvalidHostnames",
        "tlsDisableCertificateRevocationCheck",
        "tlsDisableOCSPEndpointCheck",
    ];
    if let Some(key) = EXCLUDED_BY_INSECURE.into_iter().find(|key| conn.has("tlsInsecure") && conn.has(key)) {
        let message = format!("The 'tlsInsecure' option cannot be used with the '{key}' option");
        return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
    }
    Ok(())
}

/// The driver validates the database name before connecting. Keep a name it
/// would reject for the shell's own validation after the connection.
fn take_unusual_database(conn: &mut ConnString) -> Option<String> {
    let name = conn.database();
    if !name.contains(['/', '\\', ' ', '"', '$', '\0']) {
        return None;
    }
    if conn.username.is_some() && !conn.has("authSource") {
        conn.set("authSource", &percent_encode(&name));
    }
    conn.clear_database();
    Some(name)
}

fn normalize_compressors(ctx: &Ctx<'_>, conn: &mut ConnString) -> JsResult<()> {
    let Some(value) = conn.get("compressors").map(percent_decode) else { return Ok(()) };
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
                return Err(errors::argument(
                    ctx,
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
    Ok(())
}

/// The names in the order in which the driver lists them.
const MECHANISMS: [&str; 8] =
    ["MONGODB-AWS", "DEFAULT", "GSSAPI", "PLAIN", "SCRAM-SHA-1", "SCRAM-SHA-256", "MONGODB-X509", "MONGODB-OIDC"];

fn unknown_mechanism(name: &str) -> String {
    format!("authMechanism one of {}, got {name}", MECHANISMS.join(","))
}

/// The options with a number or a boolean, as mongosh spells them.
const TYPED_OPTIONS: &[&str] = &[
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

fn uri_parse_error<'js>(
    ctx: &Ctx<'js>,
    conv: &Conv<'js>,
    conn: Option<&ConnString>,
    error: MongoError,
) -> rquickjs::Error {
    let mongodb::error::ErrorKind::InvalidArgument { message, .. } = error.kind.as_ref() else {
        return throw_driver_error(ctx, conv, error);
    };
    let (class, text) = describe_parse_error(conn, message);
    errors::raise(ctx, class, (text,))
}

/// Say what is wrong with an address in the words of mongosh's driver.
fn describe_parse_error(conn: Option<&ConnString>, message: &str) -> (ErrorClass, String) {
    let option = |name| conn.and_then(|conn| conn.get(name)).map(percent_decode);
    if let Some(problem) = message.strip_prefix("invalid server address ") {
        if problem.rsplit_once(", got ").is_some_and(|(_, port)| port.parse::<u16>() == Ok(0)) {
            return (ErrorClass::MongoParseError, "Invalid port (zero) with hostname".into());
        }
        if let Some((address, _)) = problem.split_once(": the port") {
            return (ErrorClass::MongoRuntimeError, format!("Unable to parse {address} with URL"));
        }
    }
    if message.ends_with(" is not a valid read preference") {
        let message = format!("Invalid read preference mode {:?}", option("readPreference").unwrap_or_default());
        return (ErrorClass::MongoInvalidArgumentError, message);
    }

    let text = if message == "a port cannot be specified with 'mongodb+srv'" {
        "mongodb+srv URI cannot have port number".into()
    } else if message == "cannot specify replicaSet with loadBalanced=true" {
        "loadBalanced option not supported with a replicaSet option".into()
    } else if message.starts_with("each entry in authMechanismProperties") {
        "Each entry in authMechanismProperties must be a colon-separated key-value pair".into()
    } else if let Some(name) = message.strip_suffix(" is an invalid option") {
        format!("option {name} is not supported")
    } else if let Some(mechanism) = message.strip_prefix("invalid mechanism string: ") {
        unknown_mechanism(mechanism)
    } else if let Some((key, _)) = message.strip_prefix("connection string `").and_then(|rest| rest.split_once('`')) {
        let name = TYPED_OPTIONS.iter().copied().find(|name| name.eq_ignore_ascii_case(key)).unwrap_or(key);
        let invalid_number = option(name).filter(|value| value.parse::<i64>().is_err());
        if message.ends_with("must be a boolean") {
            format!("{name} must be either \"true\" or \"false\"")
        } else {
            match invalid_number.filter(|_| message.ends_with("integer")) {
                Some(value) => format!("Expected {name} to be stringified int value, got: {value}"),
                None => message.to_owned(),
            }
        }
    } else {
        message.to_owned()
    };
    (ErrorClass::MongoParseError, text)
}

pub(crate) fn client_close(id: ClientId) {
    let Some(ClientEntry { client, cursors, encryption, in_use, .. }) =
        STATE.with(|state| state.borrow_mut().clients.remove(&id))
    else {
        return;
    };
    drop_driver_resource((cursors, encryption));
    if Rc::strong_count(&in_use) == 1 {
        shutdown_client(client);
    } else {
        // A callback invoked by a cursor operation can close its own client.
        // The driver can finish closing once that operation releases its handle.
        let closing = runtime::shared().spawn(async move { client.shutdown().await });
        STATE.with(|state| state.borrow_mut().closing.push((in_use, closing)));
    }
}

fn shutdown_client(client: Client) {
    let _ = runtime::block_on(async { client.shutdown().await });
}

fn conn_string_result<'js>(ctx: &Ctx<'js>, conn: &ConnString) -> JsResult<Object<'js>> {
    Ok(object!(ctx; "uri" => conn.to_uri(), "redacted" => conn.to_redacted(), "__normalized" => true))
}

/// Expand the address for `new Mongo(...)` and `connect(...)`.
pub(crate) fn normalize_uri<'js>(ctx: &Ctx<'js>, address: String) -> JsResult<Object<'js>> {
    use crate::connection_string::AddressError;
    let conn = ConnString::from_address(&address, None, None).map_err(|error| match error {
        AddressError::Parse(message) => errors::thrown(ctx, ErrorClass::MongoParseError, message),
        AddressError::InvalidInput(message) => errors::invalid(ctx, message),
    })?;
    conn_string_result(ctx, &conn)
}

/// A string sets a credential, null clears it, and undefined leaves it alone.
pub(crate) fn with_credentials<'js>(ctx: &Ctx<'js>, uri: &str, changes: &Object<'js>) -> JsResult<Object<'js>> {
    let mut conn = ConnString::parse(uri).map_err(|message| Exception::throw_message(ctx, &message))?;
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
        conn.set("authSource", &encode_param(&source));
    }

    let mechanism: Value = changes.get("authMechanism")?;
    if truthy(&mechanism)? {
        let supplied = mechanism.get::<rquickjs::Coerced<String>>()?.0;
        let name = supplied.to_ascii_uppercase();
        if !MECHANISMS.contains(&name.as_str()) {
            return Err(errors::thrown(ctx, ErrorClass::MongoParseError, unknown_mechanism(&supplied)));
        }
        conn.set("authMechanism", &name);
    }

    check_certificate_login(ctx, &mut conn)?;
    conn_string_result(ctx, &conn)
}

/// A login with a certificate has its own source of users and no password.
fn check_certificate_login(ctx: &Ctx<'_>, conn: &mut ConnString) -> JsResult<()> {
    if !conn.get("authMechanism").is_some_and(|name| name.eq_ignore_ascii_case("MONGODB-X509")) {
        return Ok(());
    }
    if conn.get("authSource").map(percent_decode).as_deref() != Some("$external") {
        let message = "authMechanism MONGODB-X509 requires an authSource of '$external'";
        return Err(errors::thrown(ctx, ErrorClass::MongoParseError, message));
    }
    if conn.password.take().is_some_and(|password| !password.is_empty()) {
        let message = "Password not allowed for mechanism MONGODB-X509";
        return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
    }
    Ok(())
}

fn credential_text(value: Value<'_>) -> JsResult<Option<String>> {
    if nullish(&value) {
        Ok(None)
    } else {
        Ok(Some(value.get::<rquickjs::Coerced<String>>()?.0))
    }
}
