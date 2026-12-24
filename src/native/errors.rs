//! Translation from driver failures to mongosh's public error shapes.

use std::{error::Error as _, io};

use mongodb::{
    bson::{doc, Bson, Document},
    error::{Error as MongoError, ErrorKind, WriteConcernError, WriteFailure},
    options::ServerAddress,
};
use rquickjs::{function::This, object::Property, Constructor, Ctx, Object, Result};

use super::TimeoutError;
use crate::{
    convert::{Conv, Decoding},
    errors::{add_error_label, construct, ErrorClass},
    js::{object, Builtin},
    oidc::OidcError,
};

pub(crate) fn translate<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    let translated = translate_kind(ctx, conv, error)?;
    // The driver keeps labels unordered. mongosh adds the one for its pool last.
    let mut labels: Vec<&String> = error.labels().iter().collect();
    labels.sort_by_key(|label| (*label == "ResetPool", *label));
    for label in labels {
        let label = rquickjs::String::from_str(ctx.clone(), label)?.into_value();
        add_error_label(This(translated.clone()), label)?;
    }
    Ok(translated)
}

fn translate_kind<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    let kind = error.kind.as_ref();
    let named = |class, message: &str| construct(ctx, class, (message,));
    match kind {
        ErrorKind::Command(command) => {
            let response = match server_response(error) {
                Some(response) => conv.document_to_js(&response)?,
                None => object!(ctx; "ok" => 0, "errmsg" => command.message.as_str(),
                    "code" => command.code, "codeName" => command.code_name.as_str())
                .into_value(),
            };
            construct(ctx, ErrorClass::MongoServerError, (command.message.as_str(), response))
        }
        ErrorKind::InvalidResponse { .. } => match server_response(error).filter(is_failure_without_code) {
            Some(response) => {
                let message = response.get_str("errmsg").unwrap_or_default();
                construct(ctx, ErrorClass::MongoServerError, (message, conv.document_to_js(&response)?))
            }
            None => named(ErrorClass::MongoRuntimeError, &kind.to_string()),
        },
        ErrorKind::Write(WriteFailure::WriteConcernError(concern)) => write_concern(ctx, error, concern),
        ErrorKind::Authentication { .. } => failed_authentication(ctx, conv, error),
        ErrorKind::ServerSelection { .. } => selection_error(ctx, conv, error),
        ErrorKind::Io(error) if error.kind() == io::ErrorKind::TimedOut => {
            named(ErrorClass::MongoNetworkTimeoutError, &error.to_string())
        }
        ErrorKind::Io(error) => named(ErrorClass::MongoNetworkError, &io_message(error)),
        ErrorKind::ConnectionPoolCleared { message, .. } => named(ErrorClass::MongoNetworkError, message),
        ErrorKind::DnsResolve { .. } => named(ErrorClass::MongoNetworkError, &kind.to_string()),
        ErrorKind::InvalidArgument { message, .. } => named(ErrorClass::MongoInvalidArgumentError, message),
        ErrorKind::Transaction { message, .. } => {
            let message = match message.as_str() {
                "no transaction started" => "No transaction started",
                "cannot call abortTransaction twice" => "Cannot call abortTransaction twice",
                other => other,
            };
            named(ErrorClass::MongoTransactionError, message)
        }
        ErrorKind::Encryption(error) => {
            named(ErrorClass::MongoCryptError, error.message.as_deref().unwrap_or_default())
        }
        _ => custom_error(ctx, conv, error),
    }
}

/// The driver requires a code even in failed command replies that omit it.
fn is_failure_without_code(response: &Document) -> bool {
    !response.contains_key("code")
        && matches!(response.get("ok"), Some(Bson::Double(0.0) | Bson::Int32(0) | Bson::Int64(0)))
        && response.get_str("errmsg").is_ok()
}

fn failed_authentication<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    let command_error = error
        .source()
        .and_then(|source| {
            source.downcast_ref::<MongoError>().or_else(|| source.downcast_ref::<Box<MongoError>>().map(Box::as_ref))
        })
        .filter(|source| matches!(source.kind.as_ref(), ErrorKind::Command(_)));
    if let Some(command_error) = command_error {
        return translate(ctx, conv, command_error);
    }
    let message = error.kind.to_string();
    if message.contains("not in the allowed list of hosts") {
        let message = "The server is not a trusted endpoint for OIDC authentication. Use --oidcTrustedEndpoint, \
                       or the setting oidcTrustedEndpoints, if you trust it with your access token";
        return construct(ctx, ErrorClass::MongoInvalidArgumentError, (message,));
    }
    authentication_error(ctx, authentication_message(&message))
}

/// The shell's own errors, which pass through the driver.
fn custom_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    if let Some(timeout) = error.get_custom::<TimeoutError>() {
        return timeout_error(ctx, conv, timeout);
    }
    let Some(failure) = error.get_custom::<OidcError>() else {
        return construct(ctx, ErrorClass::MongoRuntimeError, (error.kind.to_string(),));
    };
    let error = construct(ctx, ErrorClass::MongoDBOIDCError, (failure.message.as_str(),))?;
    // mongosh's class has no name of its own.
    error.prop("name", Property::from("Error").writable().configurable())?;
    Ok(error)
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

fn selection_error<'js>(ctx: &Ctx<'js>, conv: &Conv<'js>, error: &MongoError) -> Result<Object<'js>> {
    let ErrorKind::ServerSelection { message, failure, .. } = error.kind.as_ref() else {
        unreachable!("only called for server selection errors")
    };
    let Some(failure) = failure else {
        let message = message.replacen("Server selection timeout: ", "Server selection timed out: ", 1);
        return construct(ctx, ErrorClass::MongoServerSelectionError, (message,));
    };
    let cause = &failure.error;
    if matches!(cause.kind.as_ref(), ErrorKind::Authentication { .. }) || cause.get_custom::<OidcError>().is_some() {
        return translate(ctx, conv, cause);
    }
    if let ErrorKind::Command(command) = cause.kind.as_ref() {
        let translated = construct(ctx, ErrorClass::MongoServerSelectionError, (command.message.as_str(),))?;
        translated.set("code", command.code)?;
        return Ok(translated);
    }
    match ConnectFailure::from_kind(&cause.kind) {
        Some(reason) => reason.to_js(ctx, &failure.address),
        None => {
            let message = match cause.kind.as_ref() {
                ErrorKind::Io(error) if is_reset(error) => io_message(error),
                kind => format!("connection to {} failed: {kind}", failure.address),
            };
            construct(ctx, ErrorClass::MongoServerSelectionError, (message,))
        }
    }
}

fn is_reset(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::ConnectionReset
}

/// Describe a failure of an open connection as Node does.
fn io_message(error: &io::Error) -> String {
    if is_reset(error) {
        "read ECONNRESET".to_owned()
    } else {
        error.to_string()
    }
}

const DEFAULT_PORT: u16 = 27017;

/// Why a server could not be reached, in the terms of Node's network errors.
#[derive(Debug, PartialEq)]
enum ConnectFailure {
    Refused,
    TimedOut,
    UnknownHost,
    Tls(String),
}

impl ConnectFailure {
    fn from_kind(kind: &ErrorKind) -> Option<Self> {
        match kind {
            ErrorKind::Io(error) => Self::from_io(error),
            ErrorKind::DnsResolve { .. } => Some(Self::UnknownHost),
            ErrorKind::InvalidTlsConfig { message, .. } => Some(Self::Tls(message.clone())),
            _ => None,
        }
    }

    fn from_io(error: &io::Error) -> Option<Self> {
        if let Some(tls) = error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
            return Some(Self::Tls(tls_message(tls)));
        }
        match error.kind() {
            io::ErrorKind::ConnectionRefused => Some(Self::Refused),
            io::ErrorKind::TimedOut => Some(Self::TimedOut),
            // The standard library and rustls have no type for these failures.
            _ => match error.to_string().as_str() {
                text if text.starts_with("failed to lookup address information") => Some(Self::UnknownHost),
                text if text == "tls handshake eof" || text.contains("without sending TLS close_notify") => {
                    Some(Self::Tls("the server closed the connection during the TLS handshake".to_owned()))
                }
                _ => None,
            },
        }
    }

    fn to_js<'js>(&self, ctx: &Ctx<'js>, server: &ServerAddress) -> Result<Object<'js>> {
        let (host, port) = match server {
            ServerAddress::Tcp { host, port } => (host.clone(), Some(port.unwrap_or(DEFAULT_PORT))),
            other => (other.to_string(), None),
        };
        let (syscall, code, message) = match self {
            Self::Refused => ("connect", "ECONNREFUSED", format!("connect ECONNREFUSED {server}")),
            Self::TimedOut => ("connect", "ETIMEDOUT", format!("connect ETIMEDOUT {server}")),
            Self::UnknownHost => ("getaddrinfo", "ENOTFOUND", format!("getaddrinfo ENOTFOUND {host}")),
            Self::Tls(message) => ("", "", message.clone()),
        };
        let cause: Object = Builtin::Error.construct(ctx, (message.as_str(),))?;
        if !code.is_empty() {
            cause.set("code", code)?;
            cause.set("syscall", syscall)?;
        }
        match self {
            Self::Refused | Self::TimedOut => {
                if let Some(port) = port {
                    cause.set("address", host.trim_matches(['[', ']']))?;
                    cause.set("port", port)?;
                }
            }
            Self::UnknownHost => cause.set("hostname", host.as_str())?,
            Self::Tls(_) => {}
        }
        let error = construct(ctx, ErrorClass::MongoNetworkError, (message,))?;
        error.prop("cause", Property::from(cause).writable().configurable())?;
        error.set("beforeHandshake", false)?;
        Ok(error)
    }
}

/// Describe a TLS failure as OpenSSL does in Node.
fn tls_message(error: &rustls::Error) -> String {
    use rustls::CertificateError as Certificate;
    let rustls::Error::InvalidCertificate(reason) = error else { return error.to_string() };
    let known = match reason {
        Certificate::UnknownIssuer => "unable to get local issuer certificate",
        Certificate::Revoked => "certificate revoked",
        Certificate::Expired | Certificate::ExpiredContext { .. } => "certificate has expired",
        Certificate::NotValidYet | Certificate::NotValidYetContext { .. } => "certificate is not yet valid",
        Certificate::ExpiredRevocationList | Certificate::ExpiredRevocationListContext { .. } => "CRL has expired",
        Certificate::UnknownRevocationStatus => "unable to get certificate CRL",
        Certificate::BadSignature => "certificate signature failure",
        Certificate::NotValidForNameContext { expected, presented } => {
            let names: Vec<_> = presented.iter().map(|name| alternative_name(name)).collect();
            return format!(
                "Hostname/IP does not match certificate's altnames: Host: {}. is not in the cert's altnames: {}",
                expected.to_str(),
                names.join(", "),
            );
        }
        _ => return error.to_string(),
    };
    known.to_owned()
}

/// rustls lists the names of a certificate in the debug format of their types.
fn alternative_name(name: &str) -> String {
    let inside = |prefix: &str, suffix: &str| name.strip_prefix(prefix)?.strip_suffix(suffix);
    if let Some(dns) = inside("DnsName(\"", "\")") {
        format!("DNS:{dns}")
    } else if let Some(address) = inside("IpAddress(", ")") {
        format!("IP Address:{address}")
    } else {
        name.to_owned()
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
    let result = Builtin::Error.get::<Constructor>(ctx).and_then(|ctor| ctor.construct((message,)));
    match result {
        Ok(error) => ctx.throw(error),
        Err(error) => error,
    }
}

/// Reduce a failure of the driver's own authentication steps to what the server would report.
fn authentication_message(message: &str) -> String {
    let reason = message.split_once(" failure: ").map_or(message, |(_mechanism, reason)| reason);
    let lower = reason.to_lowercase();
    let from_server = lower.starts_with("authentication failed")
        || lower.starts_with("could not find user")
        || lower.contains("not authorized");
    if from_server { reason } else { "Authentication failed." }.to_owned()
}

fn authentication_error<'js>(ctx: &Ctx<'js>, message: String) -> Result<Object<'js>> {
    let response =
        object!(ctx; "ok" => 0, "errmsg" => message.as_str(), "code" => 18, "codeName" => "AuthenticationFailed");
    construct(ctx, ErrorClass::MongoServerError, (message, response))
}

#[cfg(test)]
mod tests {
    use rustls::{pki_types::ServerName, CertificateError};

    use super::*;

    #[test]
    fn network_failures_are_recognized_by_type() {
        let failure = |error: io::Error| ConnectFailure::from_kind(&ErrorKind::Io(error.into()));
        assert_eq!(failure(io::ErrorKind::ConnectionRefused.into()), Some(ConnectFailure::Refused));
        assert_eq!(failure(io::ErrorKind::TimedOut.into()), Some(ConnectFailure::TimedOut));
        assert_eq!(failure(io::ErrorKind::ConnectionReset.into()), None);
        let lookup = "failed to lookup address information: Name or service not known";
        assert_eq!(failure(io::Error::other(lookup)), Some(ConnectFailure::UnknownHost));
    }

    #[test]
    fn certificate_failures_use_the_words_of_openssl() {
        let message = |error| match ConnectFailure::from_io(&io::Error::new(
            io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(error),
        )) {
            Some(ConnectFailure::Tls(message)) => message,
            other => panic!("not a TLS failure: {other:?}"),
        };
        assert_eq!(message(CertificateError::UnknownIssuer), "unable to get local issuer certificate");
        assert_eq!(message(CertificateError::Revoked), "certificate revoked");
        assert_eq!(
            message(CertificateError::NotValidForNameContext {
                expected: ServerName::try_from("localhost").unwrap(),
                presented: vec!["DnsName(\"a.example\")".to_owned(), "IpAddress(10.0.0.1)".to_owned()],
            }),
            "Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: \
             DNS:a.example, IP Address:10.0.0.1"
        );
    }

    #[test]
    fn authentication_failures_hide_the_steps_of_the_driver() {
        assert_eq!(authentication_message("SCRAM failure: Authentication failed."), "Authentication failed.");
        assert_eq!(authentication_message("SCRAM failure: mismatched nonce"), "Authentication failed.");
        assert_eq!(authentication_message("PLAIN failure: Could not find user x"), "Could not find user x");
    }
}
