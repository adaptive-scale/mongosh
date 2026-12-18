//! Shell error classes and translation of Rust driver errors.

use rquickjs::{
    function::{Rest, This},
    object::{Accessor, Property},
    Array, Atom, Coerced, Constructor, Ctx, Function, Object, Result, Value,
};

use crate::engine::msh;

macro_rules! regex {
    ($pattern:literal) => {{
        static REGEX: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid error pattern"));
        &*REGEX
    }};
}

pub mod format;

#[derive(Clone, Copy)]
enum Fields {
    Plain,
    Shell,
    Driver,
    Server,
    BulkWrite,
}

fn argument<'js>(ctx: &Ctx<'js>, args: &[Value<'js>], index: usize) -> Value<'js> {
    args.get(index).cloned().unwrap_or_else(|| Value::new_undefined(ctx.clone()))
}

fn new_error<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, fields: Fields) -> Result<Object<'js>> {
    let message = argument(&ctx, &args, 0);
    let constructor: Constructor = msh(&ctx).get("errorConstructor")?;
    let error = constructor.construct::<_, Object>((message.clone(),))?;
    match fields {
        Fields::Plain => {}
        Fields::Shell => {
            let code = argument(&ctx, &args, 1);
            let metadata = argument(&ctx, &args, 2);
            if code.get::<Coerced<bool>>()?.0 {
                let text = format!("[{}] {}", code.get::<Coerced<String>>()?.0, message.get::<Coerced<String>>()?.0);
                error.set("code", code)?;
                error.set("message", text)?;
            }
            if metadata.get::<Coerced<bool>>()?.0 {
                error.set("metadata", metadata)?;
            }
        }
        Fields::Driver | Fields::Server | Fields::BulkWrite => {
            let set: Constructor = ctx.globals().get("Set")?;
            error.set("errorLabelSet", set.construct::<_, Object>(())?)?;
            if matches!(fields, Fields::Server | Fields::BulkWrite) {
                let response = argument(&ctx, &args, 1);
                if let Some(response) = response.as_object().filter(|_| !response.is_function()) {
                    error.set("errorResponse", response.clone())?;
                    for entry in response.props::<Atom, Value>() {
                        let (key, value) = entry?;
                        match key.to_string()?.as_str() {
                            "errorLabels" | "errmsg" | "message" | "errorResponse" => {}
                            _ => error.set(key, value)?,
                        }
                    }
                    if let Some(labels) = response.get::<_, Value>("errorLabels")?.into_array() {
                        for label in labels.iter::<Value>() {
                            add_error_label(This(error.clone()), label?)?;
                        }
                    }
                }
            }
            if matches!(fields, Fields::BulkWrite) {
                if !error.get::<_, Value>("writeErrors")?.is_array() {
                    error.set("writeErrors", Array::new(ctx.clone())?)?;
                }
                error.set("result", argument(&ctx, &args, 2))?;
            }
        }
    }
    Ok(error)
}

fn define_class<'js>(
    ctx: &Ctx<'js>,
    classes: &Object<'js>,
    name: &str,
    base: &Object<'js>,
    fields: Fields,
) -> Result<Object<'js>> {
    let proto: Object = base.get("prototype")?;
    let proto = Object::new_proto(ctx.clone(), Some(&proto))?;
    proto.prop("name", Property::from(name).writable().configurable())?;
    let ctor = Constructor::new_prototype(ctx, proto.clone(), move |ctx, args| new_error(ctx, args, fields))?
        .into_inner()
        .with_name(name)?
        .with_length(1)?;
    ctor.set_prototype(Some(base))?;
    classes.set(name, ctor)?;
    Ok(proto)
}

fn error_labels<'js>(ctx: Ctx<'js>, This(error): This<Object<'js>>) -> Result<Array<'js>> {
    let array: Object = ctx.globals().get("Array")?;
    let from: Function = array.get("from")?;
    from.call((This(array), error.get::<_, Value>("errorLabelSet")?))
}

fn has_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<bool> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("has")?.call((This(labels), label))
}

fn add_error_label<'js>(This(error): This<Object<'js>>, label: Value<'js>) -> Result<()> {
    let labels: Object = error.get("errorLabelSet")?;
    labels.get::<_, Function>("add")?.call((This(labels), label))
}

pub fn construct<'js>(ctx: &Ctx<'js>, name: &str, args: impl rquickjs::function::IntoArgs<'js>) -> Result<Object<'js>> {
    let errors: Object = msh(ctx).get("errors")?;
    errors.get::<_, Constructor>(name)?.construct(args)
}

pub fn invalid_input<'js>(ctx: Ctx<'js>, message: Value<'js>) -> Result<Object<'js>> {
    construct(&ctx, "MongoshInvalidInputError", (message, "COMMON-10001"))
}

pub fn interrupted(ctx: Ctx<'_>) -> Result<Object<'_>> {
    construct(&ctx, "MongoshInterruptedError", ("execution was interrupted",))
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let internals = msh(ctx);
    let builtin: Object = ctx.globals().get("Error")?;
    internals.prop("errorConstructor", Property::from(builtin.clone()))?;
    let classes = Object::new(ctx.clone())?;
    define_class(ctx, &classes, "MongoshBaseError", &builtin, Fields::Shell)?;
    let shell_base: Object = classes.get("MongoshBaseError")?;
    for name in [
        "MongoshInvalidInputError",
        "MongoshRuntimeError",
        "MongoshInternalError",
        "MongoshUnimplementedError",
        "MongoshDeprecatedError",
        "MongoshCommandFailed",
        "MongoshWarning",
    ] {
        define_class(ctx, &classes, name, &shell_base, Fields::Shell)?;
    }
    define_class(ctx, &classes, "MongoshInterruptedError", &builtin, Fields::Plain)?;
    let mongo = define_class(ctx, &classes, "MongoError", &builtin, Fields::Driver)?;
    mongo.prop(
        "errmsg",
        Accessor::from(|This(object): This<Object<'js>>| object.get::<_, Value>("message")).configurable(),
    )?;
    mongo.prop("errorLabels", Accessor::from(error_labels).configurable())?;
    mongo.prop(
        "hasErrorLabel",
        Property::from(Function::new(ctx.clone(), has_error_label)?.with_name("hasErrorLabel")?)
            .writable()
            .configurable(),
    )?;
    mongo.prop(
        "addErrorLabel",
        Property::from(Function::new(ctx.clone(), add_error_label)?.with_name("addErrorLabel")?)
            .writable()
            .configurable(),
    )?;

    for (name, base, fields) in [
        ("MongoDriverError", "MongoError", Fields::Driver),
        ("MongoAPIError", "MongoDriverError", Fields::Driver),
        ("MongoRuntimeError", "MongoDriverError", Fields::Driver),
        ("MongoInvalidArgumentError", "MongoAPIError", Fields::Driver),
        ("MongoCursorExhaustedError", "MongoAPIError", Fields::Driver),
        ("MongoCursorInUseError", "MongoAPIError", Fields::Driver),
        ("MongoBatchReExecutionError", "MongoAPIError", Fields::Driver),
        ("MongoNotConnectedError", "MongoAPIError", Fields::Driver),
        ("MongoExpiredSessionError", "MongoAPIError", Fields::Driver),
        ("MongoTransactionError", "MongoAPIError", Fields::Driver),
        ("MongoParseError", "MongoDriverError", Fields::Driver),
        ("MongoNetworkError", "MongoError", Fields::Driver),
        ("MongoNetworkTimeoutError", "MongoNetworkError", Fields::Driver),
        ("MongoServerSelectionError", "MongoError", Fields::Driver),
        ("MongoServerError", "MongoError", Fields::Server),
        ("MongoWriteConcernError", "MongoServerError", Fields::Server),
        ("MongoBulkWriteError", "MongoServerError", Fields::BulkWrite),
    ] {
        define_class(ctx, &classes, name, &classes.get(base)?, fields)?;
    }
    let bulk: Object = classes.get::<_, Object>("MongoBulkWriteError")?.get("prototype")?;
    for key in [
        "insertedCount",
        "matchedCount",
        "modifiedCount",
        "deletedCount",
        "upsertedCount",
        "insertedIds",
        "upsertedIds",
    ] {
        bulk.prop(
            key,
            Accessor::from(move |ctx: Ctx<'js>, This(object): This<Object<'js>>| {
                let result: Value = object.get("result")?;
                if let Some(result) = result.as_object() {
                    result.get::<_, Value>(key)
                } else {
                    Ok(Value::new_undefined(ctx))
                }
            })
            .configurable(),
        )?;
    }
    internals.set("errors", classes)?;
    internals.set("invalidInput", Function::new(ctx.clone(), invalid_input)?)?;
    internals.set("interruptedError", Function::new(ctx.clone(), interrupted)?)?;
    internals.set("driverError", Function::new(ctx.clone(), driver_error)?)?;
    format::register(ctx)
}

fn clean_driver_text(text: &str) -> String {
    let text = regex!(r",?\s*labels: \{[^}]*\}").replace_all(text, "");
    let text = text.strip_prefix("Kind: ").unwrap_or(&text);
    let text = text.strip_prefix("I/O error: ").unwrap_or(text);
    regex!(r",\s*(source|server response|wire_version): None").replace_all(text, "").trim().to_owned()
}

fn tls_reason(reason: &str) -> String {
    let text = regex!(r": https://docs\.rs/\S*").replace(reason, "");
    if let Some(name) =
        regex!(r#"certificate not valid for name "([^"]*)"; certificate is only valid for (.*)$"#).captures(&text)
    {
        let altnames = regex!(r#"DnsName\("([^"]*)"\)"#).replace_all(&name[2], "DNS:$1");
        let altnames = regex!(r"IpAddress\(([^)]*)\)").replace_all(&altnames, "IP Address:$1").replace(" or ", ", ");
        return format!(
            "Hostname/IP does not match certificate's altnames: Host: {}. is not in the cert's altnames: {altnames}",
            &name[1],
        );
    }
    let known = [
        (regex!(r"invalid peer certificate: UnknownIssuer"), "unable to get local issuer certificate"),
        (regex!(r"invalid peer certificate: Revoked"), "certificate revoked"),
        (regex!(r"invalid peer certificate: (Expired|certificate expired)"), "certificate has expired"),
        (regex!(r"invalid peer certificate: (NotValidYet|certificate not valid yet)"), "certificate is not yet valid"),
        (regex!(r"certificate revocation list expired|ExpiredRevocationList"), "CRL has expired"),
        (regex!(r"UnknownRevocationStatus"), "unable to get certificate CRL"),
        (regex!(r"invalid peer certificate: BadSignature"), "certificate signature failure"),
        (
            regex!(r"tls handshake eof|peer closed connection without sending TLS close_notify"),
            "the server closed the connection during the TLS handshake",
        ),
    ];
    known
        .into_iter()
        .find(|(pattern, _)| pattern.is_match(&text))
        .map_or_else(|| text.into_owned(), |(_, message)| message.to_owned())
}

fn authentication_message(text: &str) -> String {
    let cleaned = clean_driver_text(text);
    let cleaned = regex!(r"^[A-Z0-9-]+ failure: ").replace(&cleaned, "");
    if let Some(command) = regex!(r"Command failed: Error code [0-9]+ \([^)]*\): (.*?)(, labels|$)").captures(&cleaned)
    {
        return command[1].trim().to_owned();
    }
    if regex!(r"(?i)^(Authentication failed|Could not find user|.*not authorized)").is_match(&cleaned) {
        cleaned.into_owned()
    } else {
        "Authentication failed.".to_owned()
    }
}

enum SelectionFailure {
    Network(String),
    Authentication(String),
    Other(String),
}

fn describe_selection_failure(message: &str) -> SelectionFailure {
    let address = regex!(r"Address: ([^,\s]+), Type: Unknown, Error: (.*?)(?:\s*\}\s*(?:,\s*\{|\]))")
        .captures(message)
        .or_else(|| regex!(r"Address: ([^,\s]+), Type: Unknown, Error: ([^}]*)").captures(message));
    let Some(address) = address else {
        let message =
            clean_driver_text(message).replacen("Server selection timeout: ", "Server selection timed out: ", 1);
        return SelectionFailure::Other(message);
    };
    let host_port = &address[1];
    let reason = clean_driver_text(&address[2]);
    if regex!(r"(?i)refused").is_match(&reason) {
        SelectionFailure::Network(format!("connect ECONNREFUSED {host_port}"))
    } else if regex!(r"(?i)Authentication failed|[A-Z0-9-]+ failure:|AuthenticationFailed|Could not find user")
        .is_match(&reason)
    {
        SelectionFailure::Authentication(authentication_message(&reason))
    } else if regex!(r"(?i)timed out|timeout").is_match(&reason) {
        SelectionFailure::Network(format!("connect ETIMEDOUT {host_port}"))
    } else if regex!(r"(?i)No such host|failed to lookup|nodename nor servname|Name or service not known|resolve")
        .is_match(&reason)
    {
        SelectionFailure::Network(format!("getaddrinfo ENOTFOUND {}", regex!(r":[0-9]+$").replace(host_port, "")))
    } else if regex!(r"(?i)tls|ssl|certificate|handshake|close_notify").is_match(&reason) {
        SelectionFailure::Network(tls_reason(&reason))
    } else {
        SelectionFailure::Other(format!("connection to {host_port} failed: {reason}"))
    }
}

fn authentication_error<'js>(ctx: &Ctx<'js>, message: String) -> Result<Object<'js>> {
    let response = Object::new(ctx.clone())?;
    response.set("ok", 0)?;
    response.set("errmsg", message.as_str())?;
    response.set("code", 18)?;
    response.set("codeName", "AuthenticationFailed")?;
    construct(ctx, "MongoServerError", (message, response))
}

pub fn driver_error<'js>(ctx: Ctx<'js>, info: Object<'js>) -> Result<Object<'js>> {
    let message: Value = info.get("message")?;
    let error = match info.get::<_, String>("kind")?.as_str() {
        "command" => {
            let response: Value = info.get("response")?;
            let response = if response.get::<Coerced<bool>>()?.0 {
                response
            } else {
                let response = Object::new(ctx.clone())?;
                response.set("ok", 0)?;
                response.set("errmsg", message.clone())?;
                response.set("code", info.get::<_, Value>("code")?)?;
                response.set("codeName", info.get::<_, Value>("codeName")?)?;
                response.into_value()
            };
            construct(&ctx, "MongoServerError", (message, response))?
        }
        "authentication" => authentication_error(&ctx, authentication_message(&message.get::<Coerced<String>>()?.0))?,
        "serverSelection" => match describe_selection_failure(&message.get::<Coerced<String>>()?.0) {
            SelectionFailure::Authentication(reason) => authentication_error(&ctx, reason)?,
            SelectionFailure::Network(reason) => construct(&ctx, "MongoNetworkError", (reason,))?,
            SelectionFailure::Other(reason) => construct(&ctx, "MongoServerSelectionError", (reason,))?,
        },
        "network" => construct(&ctx, "MongoNetworkError", (clean_driver_text(&message.get::<Coerced<String>>()?.0),))?,
        "dns" => construct(&ctx, "MongoNetworkError", (message,))?,
        "invalidArgument" => construct(&ctx, "MongoInvalidArgumentError", (message,))?,
        "transaction" => construct(&ctx, "MongoTransactionError", (message,))?,
        "tlsSetup" => ctx.globals().get::<_, Constructor>("Error")?.construct((message,))?,
        _ => construct(&ctx, "MongoRuntimeError", (message,))?,
    };
    if let Some(labels) = info.get::<_, Value>("errorLabels")?.into_array() {
        for label in labels.iter::<Value>() {
            add_error_label(This(error.clone()), label?)?;
        }
    }
    Ok(error)
}
