//! Translation from driver failures to mongosh's public error shapes.

use crate::errors::ErrorClass;
use std::error::Error as _;

use mongodb::{
    bson::{doc, Bson, Document},
    error::{Error as MongoError, ErrorKind, WriteConcernError, WriteFailure},
};
use rquickjs::{function::This, object::Property, Constructor, Ctx, Object, Result};

use super::{add_error_label, construct};
use crate::{
    convert::{Conv, Decoding},
    native::TimeoutError,
};

pub(crate) fn translate<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    let kind = error.kind.as_ref();
    let translated = match kind {
        ErrorKind::Command(command) => {
            let response = if let Some(response) = server_response(error) {
                conv.document_to_js(&response)?
            } else {
                let response = crate::js::object!(ctx;
                    "ok" => 0, "errmsg" => command.message.as_str(),
                    "code" => command.code, "codeName" => command.code_name.as_str());
                response.into_value()
            };
            construct(ctx, ErrorClass::MongoServerError, (command.message.as_str(), response))?
        }
        ErrorKind::InvalidResponse { .. } => {
            // The driver requires a code even in failed command replies that omit it.
            let response = server_response(error).filter(|response| {
                !response.contains_key("code")
                    && matches!(response.get("ok"), Some(Bson::Double(0.0) | Bson::Int32(0) | Bson::Int64(0)))
            });
            if let Some((response, message)) = response
                .as_ref()
                .and_then(|response| response.get_str("errmsg").ok().map(|message| (response, message)))
            {
                construct(ctx, ErrorClass::MongoServerError, (message, conv.document_to_js(response)?))?
            } else {
                construct(ctx, ErrorClass::MongoRuntimeError, (kind.to_string(),))?
            }
        }
        ErrorKind::Write(WriteFailure::WriteConcernError(concern)) => write_concern(ctx, error, concern)?,
        ErrorKind::Authentication { .. } => {
            if let Some(command_error) = error
                .source()
                .and_then(|source| {
                    source
                        .downcast_ref::<MongoError>()
                        .or_else(|| source.downcast_ref::<Box<MongoError>>().map(Box::as_ref))
                })
                .filter(|source| matches!(source.kind.as_ref(), ErrorKind::Command(_)))
            {
                translate(ctx, conv, command_error)?
            } else {
                authentication_error(ctx, authentication_message(&kind.to_string()))?
            }
        }
        ErrorKind::ServerSelection { .. } => selection_error(ctx, error)?,
        ErrorKind::Io(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            construct(ctx, ErrorClass::MongoNetworkTimeoutError, (error.to_string(),))?
        }
        ErrorKind::Io(_) | ErrorKind::ConnectionPoolCleared { .. } => {
            construct(ctx, ErrorClass::MongoNetworkError, (clean_driver_text(&kind.to_string()),))?
        }
        ErrorKind::DnsResolve { .. } => construct(ctx, ErrorClass::MongoNetworkError, (kind.to_string(),))?,
        ErrorKind::InvalidArgument { message, .. } => {
            construct(ctx, ErrorClass::MongoInvalidArgumentError, (message.as_str(),))?
        }
        ErrorKind::Transaction { message, .. } => {
            let message = match message.as_str() {
                "no transaction started" => "No transaction started",
                "cannot call abortTransaction twice" => "Cannot call abortTransaction twice",
                other => other,
            };
            construct(ctx, ErrorClass::MongoTransactionError, (message,))?
        }
        _ => match error.get_custom::<TimeoutError>() {
            Some(timeout) => timeout_error(ctx, conv, timeout)?,
            None => construct(ctx, ErrorClass::MongoRuntimeError, (kind.to_string(),))?,
        },
    };
    // The driver keeps labels unordered. mongosh adds the one for its pool last.
    let mut labels: Vec<&String> = error.labels().iter().collect();
    labels.sort_by_key(|label| (*label == "ResetPool", *label));
    for label in labels {
        let label = rquickjs::String::from_str(ctx.clone(), label)?.into_value();
        add_error_label(This(translated.clone()), label)?;
    }
    Ok(translated)
}

fn timeout_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, timeout: &TimeoutError) -> Result<Object<'js>> {
    const CLASS: ErrorClass = ErrorClass::MongoOperationTimeoutError;
    match timeout {
        TimeoutError::Client(timeout) => {
            construct(ctx, CLASS, (format!("Timed out during socket read ({}ms)", timeout.as_millis()),))
        }
        TimeoutError::Server(cause) => {
            let error = construct(ctx, CLASS, ("Server reported a timeout error",))?;
            error.prop("cause", Property::from(translate(ctx, conv, cause)?).writable().configurable())?;
            Ok(error)
        }
    }
}

fn selection_error<'js>(ctx: &Ctx<'js>, error: &MongoError) -> Result<Object<'js>> {
    let source = error.source().and_then(|source| {
        source.downcast_ref::<MongoError>().or_else(|| source.downcast_ref::<Box<MongoError>>().map(Box::as_ref))
    });
    if let Some(ErrorKind::Command(command)) = source.map(|source| source.kind.as_ref()) {
        let translated = construct(ctx, ErrorClass::MongoServerSelectionError, (command.message.as_str(),))?;
        translated.set("code", command.code)?;
        return Ok(translated);
    }
    match describe_selection_failure(&error.kind.to_string()) {
        SelectionFailure::Authentication(reason) => authentication_error(ctx, reason),
        SelectionFailure::Network(reason) => {
            let error = construct(ctx, ErrorClass::MongoNetworkError, (reason.as_str(),))?;
            let constructor: Constructor = crate::engine::msh(ctx).get("errorConstructor")?;
            let cause: Object = constructor.construct((reason.as_str(),))?;
            if let Some((syscall, endpoint)) = reason.split_once(' ') {
                if let Some((code, address)) = endpoint.split_once(' ').filter(|(code, _)| code.starts_with('E')) {
                    cause.set("code", code)?;
                    cause.set("syscall", syscall)?;
                    if let Some((host, port)) = address
                        .rsplit_once(':')
                        .and_then(|(host, port)| port.parse::<u16>().ok().map(|port| (host, port)))
                    {
                        cause.set("address", host.trim_matches(['[', ']']))?;
                        cause.set("port", port)?;
                    } else if syscall == "getaddrinfo" {
                        cause.set("hostname", address)?;
                    }
                }
            }
            error.prop("cause", Property::from(cause).writable().configurable())?;
            error.set("beforeHandshake", false)?;
            Ok(error)
        }
        SelectionFailure::Other(reason) => construct(ctx, ErrorClass::MongoServerSelectionError, (reason,)),
    }
}

fn server_response(error: &MongoError) -> Option<Document> {
    error.server_response().and_then(|raw| Document::try_from(raw.as_ref()).ok())
}

fn write_concern<'js>(ctx: &Ctx<'js>, error: &MongoError, concern: &WriteConcernError) -> Result<Object<'js>> {
    let result = server_response(error).unwrap_or_else(|| {
        let mut detail = doc! { "code": concern.code, "codeName": &concern.code_name, "errmsg": &concern.message };
        if let Some(info) = &concern.details {
            detail.insert("errInfo", info.clone());
        }
        doc! { "ok": 1, "writeConcernError": detail }
    });
    write_concern_reply(ctx, &result)
}

/// Report a reply whose write was applied but did not reach its write concern.
pub(crate) fn check_write_concern(ctx: &Ctx<'_>, reply: &Document) -> Result<()> {
    if !reply.contains_key("writeConcernError") {
        return Ok(());
    }
    Err(ctx.throw(write_concern_reply(ctx, reply)?.into_value()))
}

fn write_concern_reply<'js>(ctx: &Ctx<'js>, reply: &Document) -> Result<Object<'js>> {
    let conv = Conv::new(ctx)?.with_decoding(Decoding::PROMOTED_LONGS);
    let mut response = reply.clone();
    if let Ok(detail) = reply.get_document("writeConcernError") {
        response.extend(detail.clone());
    }
    let message = response.get_str("errmsg").ok();
    let error = construct(ctx, ErrorClass::MongoWriteConcernError, (message, conv.document_to_js(&response)?))?;
    error.set("result", conv.document_to_js(reply)?)?;
    Ok(error)
}

pub(crate) fn tls_setup_error(ctx: &Ctx<'_>, message: &str) -> rquickjs::Error {
    let result = ctx.globals().get::<_, Constructor>("Error").and_then(|ctor| ctor.construct((message,)));
    match result {
        Ok(error) => ctx.throw(error),
        Err(error) => error,
    }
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
    construct(ctx, ErrorClass::MongoServerError, (message, response))
}
