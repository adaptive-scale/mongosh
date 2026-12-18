//! Normalize positional addresses and apply command-line connection options.

use super::Cli;
use crate::connection_string::{encode_param, percent_encode, redact_input, ConnString};

fn is_plain_host_list(value: &str) -> bool {
    !value.is_empty()
        && value.split(',').all(|part| {
            let (host, port) = match part.rsplit_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (part, None),
            };
            !host.is_empty()
                && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                && port.is_none_or(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        })
}

fn conflict_check(cli: &Cli) -> Result<(), String> {
    if cli.host.is_some() || cli.port.is_some() {
        return Err("MongoshInvalidInputError: [COMMON-10001] If a full URI is provided, you cannot also specify --host or --port".to_string());
    }
    Ok(())
}

/// Build the connection string from the db address and --host/--port, the
/// way mongosh does, without the credential and TLS options applied yet.
fn base_conn_string(cli: &Cli) -> Result<ConnString, String> {
    let address = cli.connection.as_deref().unwrap_or("");
    let default_host = cli.host.clone().unwrap_or_else(|| "127.0.0.1".into());
    let default_port = cli.port.clone().unwrap_or_else(|| "27017".into());

    if address.starts_with("mongodb+srv://") {
        conflict_check(cli)?;
        return ConnString::parse(address);
    }
    if address.starts_with("mongodb://") {
        conflict_check(cli)?;
        let mut conn = ConnString::parse(address)?;
        add_direct_connection(&mut conn);
        return Ok(conn);
    }

    // --host replSet/host1:port,host2:port
    if let Some(host) = &cli.host {
        if let Some((set_name, hosts)) = host.split_once('/') {
            if !set_name.is_empty() && is_plain_host_list(hosts) {
                let mut conn = ConnString::parse(&format!("mongodb://{hosts}/{}", percent_encode(address)))?;
                conn.set("replicaSet", &percent_encode(set_name));
                return Ok(conn);
            }
        }
        // --host host1:port,host2:port
        if host.contains(',') && is_plain_host_list(host) {
            return ConnString::parse(&format!("mongodb://{host}/{}", percent_encode(address)));
        }
    }

    if address.is_empty() {
        let host = if default_host.contains(':') && cli.port.is_none() {
            default_host.clone()
        } else {
            format!("{default_host}:{default_port}")
        };
        let mut conn = ConnString::parse(&format!("mongodb://{host}/"))?;
        conn.set("directConnection", "true");
        return Ok(conn);
    }

    // host[:port][/db], or just a database name.
    let (host_port, db) = match address.split_once('/') {
        Some((h, d)) => (h, Some(d)),
        None => (address, None),
    };
    let (mut host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            (Some(h.to_string()), Some(p.to_string()))
        }
        _ => (Some(host_port.to_string()), None),
    };
    let host_ok = host.as_deref().is_some_and(|h| {
        h.len() >= 2
            && h.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    });
    let mut database = db.map(|d| d.to_string());
    if !host_ok || db.is_some_and(|d| d.chars().any(char::is_whitespace)) {
        if address.chars().any(|c| matches!(c, '/' | '\\' | '.' | ' ' | '"' | '$')) {
            return Err(format!("MongoshInvalidInputError: [COMMON-10001] Invalid URI: {}", redact_input(address)));
        }
        host = None;
        database = Some(address.to_string());
    } else if port.is_none() && database.is_none() && !host.as_deref().unwrap_or("").contains('.') {
        // No port, no db and no dot: "foo" is a database, "foo.bar" a host.
        database = host.take();
    }
    if host.is_some() || port.is_some() {
        conflict_check(cli)?;
    }
    let mut conn = ConnString::parse(&format!(
        "mongodb://{}:{}/{}",
        host.unwrap_or(default_host),
        port.unwrap_or(default_port),
        percent_encode(&database.unwrap_or_default())
    ))?;
    add_direct_connection(&mut conn);
    Ok(conn)
}

/// A single host without a replica set name is connected to directly instead
/// of being used as a seed for discovery.
fn add_direct_connection(conn: &mut ConnString) {
    if !conn.is_srv()
        && !conn.has("replicaSet")
        && !conn.has("directConnection")
        && !conn.has("loadBalanced")
        && conn.hosts().count() == 1
    {
        conn.set("directConnection", "true");
    }
}

pub fn build_conn_string(cli: &Cli) -> Result<ConnString, String> {
    let mut conn = base_conn_string(cli)?;

    if !conn.has("serverSelectionTimeoutMS") && conn.all_hosts_loopback() {
        conn.set("serverSelectionTimeoutMS", "2000");
    }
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
        conn.set("appName", &format!("mongo-sh+{}", env!("CARGO_PKG_VERSION")));
    }
    Ok(conn)
}
