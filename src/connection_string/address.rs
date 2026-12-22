//! Expand shell address shorthand before applying caller-specific URI options.

use super::{percent_encode, redact_input, ConnString};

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

#[derive(Debug)]
pub(crate) enum AddressError {
    Parse(String),
    InvalidInput(String),
}

impl ConnString {
    pub(crate) fn from_address(address: &str, host: Option<&str>, port: Option<&str>) -> Result<Self, AddressError> {
        let mut conn = base_address(address, host, port)?;
        if !conn.has("serverSelectionTimeoutMS") && conn.all_hosts_loopback() {
            conn.set("serverSelectionTimeoutMS", "2000");
        }
        Ok(conn)
    }
}

/// Expand a full URI, a host specifier, or a database name.
fn base_address(
    address: &str,
    supplied_host: Option<&str>,
    supplied_port: Option<&str>,
) -> Result<ConnString, AddressError> {
    let supplied_host = supplied_host.filter(|host| !host.is_empty());
    let parse = |uri: &str| ConnString::parse(uri).map_err(AddressError::Parse);
    let check_conflict = || {
        if supplied_host.is_some() || supplied_port.is_some() {
            return Err(AddressError::InvalidInput(
                "If a full URI is provided, you cannot also specify --host or --port".to_owned(),
            ));
        }
        Ok(())
    };
    let default_host = supplied_host.unwrap_or("127.0.0.1");
    let default_port = supplied_port.unwrap_or("27017");

    if address.starts_with("mongodb+srv://") {
        check_conflict()?;
        return parse(address);
    }
    if address.starts_with("mongodb://") {
        check_conflict()?;
        let mut conn = parse(address)?;
        add_direct_connection(&mut conn);
        return Ok(conn);
    }

    // --host replSet/host1:port,host2:port
    if let Some(host) = supplied_host {
        if let Some(invalid) = host.chars().find(|c| matches!(c, '?' | '#' | '@')) {
            return Err(AddressError::InvalidInput(format!(
                "The --host argument contains an invalid character: {invalid}"
            )));
        }
        if let Some((set_name, hosts)) = host.split_once('/') {
            if !set_name.is_empty() && is_plain_host_list(hosts) {
                let mut conn = parse(&format!("mongodb://{hosts}/{}", percent_encode(address)))?;
                conn.set("replicaSet", &percent_encode(set_name));
                return Ok(conn);
            }
        }
        // --host host1:port,host2:port
        if host.contains(',') && is_plain_host_list(host) {
            return parse(&format!("mongodb://{host}/{}", percent_encode(address)));
        }
        let host_port = host.split_once(']').map_or(host, |(_, suffix)| suffix);
        if supplied_port.is_some()
            && host_port
                .rsplit_once(':')
                .is_some_and(|(_, port)| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()))
        {
            check_conflict()?;
        }
    }

    if address.is_empty() {
        let host = if default_host.contains(':') && supplied_port.is_none() {
            default_host.to_owned()
        } else {
            format!("{default_host}:{default_port}")
        };
        let mut conn = parse(&format!("mongodb://{host}/"))?;
        conn.set("directConnection", "true");
        return Ok(conn);
    }

    // host[:port][/db], or just a database name.
    let (host_port, db) = match address.split_once('/') {
        Some((h, d)) => (h, Some(d)),
        None => (address, None),
    };
    let (mut host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|byte| byte.is_ascii_digit()) => (Some(h), Some(p)),
        _ => (Some(host_port), None),
    };
    let host_ok = host.is_some_and(|h| {
        h.len() >= 2
            && h.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
            && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    });
    let mut database = db;
    if !host_ok || db.is_some_and(|d| d.chars().any(char::is_whitespace)) {
        if address.chars().any(|c| matches!(c, '/' | '\\' | '.' | ' ' | '"' | '$')) {
            return Err(AddressError::InvalidInput(format!("Invalid URI: {}", redact_input(address))));
        }
        host = None;
        database = Some(address);
    } else if port.is_none() && database.is_none() && !host.unwrap_or("").contains('.') {
        // No port, no db and no dot: "foo" is a database, "foo.bar" a host.
        database = host.take();
    }
    if host.is_some() || port.is_some() {
        check_conflict()?;
    }
    let mut conn = parse(&format!(
        "mongodb://{}:{}/{}",
        host.unwrap_or(default_host),
        port.unwrap_or(default_port),
        percent_encode(database.unwrap_or_default())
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
