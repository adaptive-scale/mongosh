//! Normalize positional addresses and apply command-line connection options.

use super::Cli;
use crate::connection_string::{encode_param, percent_encode, AddressError, ConnString};

pub fn build_conn_string(cli: &Cli) -> Result<ConnString, AddressError> {
    let mut conn =
        ConnString::from_address(cli.connection.as_deref().unwrap_or(""), cli.host.as_deref(), cli.port.as_deref())?;
    if let Some(user) = &cli.username {
        conn.username = Some(user.clone());
    }
    if let Some(password) = &cli.password {
        conn.password = Some(password.clone());
    }
    if let Some(db) = &cli.auth_db {
        conn.set("authSource", &encode_param(db));
    }
    if let Some(mechanism) = &cli.auth_mechanism {
        conn.set("authMechanism", &encode_param(mechanism));
    }
    let mut mechanism_properties: Vec<String> = Vec::new();
    if let Some(token) = &cli.aws_session_token {
        mechanism_properties.push(format!("AWS_SESSION_TOKEN:{}", encode_param(token)));
    }
    if let Some(service) = &cli.gssapi_service_name {
        mechanism_properties.push(format!("SERVICE_NAME:{}", encode_param(service)));
    }
    if !mechanism_properties.is_empty() {
        conn.set("authMechanismProperties", &mechanism_properties.join(","));
    }
    if cli.tls {
        conn.set("tls", "true");
    }
    if let Some(path) = &cli.tls_cert_key_file {
        conn.set("tlsCertificateKeyFile", &percent_encode(path));
    }
    if let Some(password) = &cli.tls_cert_key_password {
        conn.set("tlsCertificateKeyFilePassword", &percent_encode(password));
    }
    if let Some(path) = &cli.tls_ca_file {
        conn.set("tlsCAFile", &percent_encode(path));
    }
    if cli.tls_allow_invalid_hostnames {
        conn.set("tlsAllowInvalidHostnames", "true");
    }
    if cli.tls_allow_invalid_certificates {
        conn.set("tlsAllowInvalidCertificates", "true");
    }
    if let Some(path) = &cli.tls_crl_file {
        conn.set("tlsCRLFile", &percent_encode(path));
    }
    if let Some(retry) = cli.retry_writes {
        conn.set("retryWrites", if retry { "true" } else { "false" });
    }
    if !conn.has("appName") {
        conn.set("appName", crate::connection_string::DEFAULT_APP_NAME);
    }
    Ok(conn)
}
