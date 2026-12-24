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

fn parse(uri: &str) -> Result<ConnString, AddressError> {
    ConnString::parse(uri).map_err(AddressError::Parse)
}

/// The --host and --port arguments.
#[derive(Clone, Copy)]
struct Supplied<'a> {
    host: Option<&'a str>,
    port: Option<&'a str>,
}

impl Supplied<'_> {
    /// The address already names the server, so the arguments must not.
    fn check_absent(self) -> Result<(), AddressError> {
        if self.host.is_some() || self.port.is_some() {
            return Err(AddressError::InvalidInput(
                "If a full URI is provided, you cannot also specify --host or --port".to_owned(),
            ));
        }
        Ok(())
    }

    fn host_or_default(&self) -> &str {
        self.host.unwrap_or("127.0.0.1")
    }

    fn port_or_default(&self) -> &str {
        self.port.unwrap_or("27017")
    }
}

/// Expand a full URI, a host specifier, or a database name.
fn base_address(address: &str, host: Option<&str>, port: Option<&str>) -> Result<ConnString, AddressError> {
    let supplied = Supplied { host: host.filter(|host| !host.is_empty()), port };
    if address.starts_with("mongodb+srv://") {
        supplied.check_absent()?;
        return parse(address);
    }
    if address.starts_with("mongodb://") {
        supplied.check_absent()?;
        let mut conn = parse(address)?;
        add_direct_connection(&mut conn);
        return Ok(conn);
    }
    if let Some(conn) = supplied_host_list(address, supplied)? {
        return Ok(conn);
    }
    if address.is_empty() {
        let host = supplied.host_or_default();
        let host = if host.contains(':') && supplied.port.is_none() {
            host.to_owned()
        } else {
            format!("{host}:{}", supplied.port_or_default())
        };
        let mut conn = parse(&format!("mongodb://{host}/"))?;
        conn.set("directConnection", "true");
        return Ok(conn);
    }
    short_address(address, supplied)
}

/// Check --host, and use it as a whole when it lists several hosts. The
/// address is then the database name.
fn supplied_host_list(address: &str, supplied: Supplied<'_>) -> Result<Option<ConnString>, AddressError> {
    let Some(host) = supplied.host else { return Ok(None) };
    if let Some(invalid) = host.chars().find(|c| matches!(c, '?' | '#' | '@')) {
        return Err(AddressError::InvalidInput(format!(
            "The --host argument contains an invalid character: {invalid}"
        )));
    }
    // --host replSet/host1:port,host2:port
    if let Some((set_name, hosts)) = host.split_once('/') {
        if !set_name.is_empty() && is_plain_host_list(hosts) {
            let mut conn = parse(&format!("mongodb://{hosts}/{}", percent_encode(address)))?;
            conn.set("replicaSet", &percent_encode(set_name));
            return Ok(Some(conn));
        }
    }
    // --host host1:port,host2:port
    if host.contains(',') && is_plain_host_list(host) {
        return parse(&format!("mongodb://{host}/{}", percent_encode(address))).map(Some);
    }
    let host_port = host.split_once(']').map_or(host, |(_, suffix)| suffix);
    if supplied.port.is_some() && host_port.rsplit_once(':').is_some_and(|(_, port)| is_port(port)) {
        supplied.check_absent()?;
    }
    Ok(None)
}

fn is_port(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Expand `host[:port][/db]`, or just a database name.
fn short_address(address: &str, supplied: Supplied<'_>) -> Result<ConnString, AddressError> {
    let (host_port, db) = match address.split_once('/') {
        Some((h, d)) => (h, Some(d)),
        None => (address, None),
    };
    let (name, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if is_port(p) => (h, Some(p)),
        _ => (host_port, None),
    };
    let host_ok = name.len() >= 2
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    let (host, database) = if !host_ok || db.is_some_and(|d| d.chars().any(char::is_whitespace)) {
        if address.chars().any(|c| matches!(c, '/' | '\\' | '.' | ' ' | '"' | '$')) {
            return Err(AddressError::InvalidInput(format!("Invalid URI: {}", redact_input(address))));
        }
        (None, Some(address))
    } else if port.is_none() && db.is_none() && !name.contains('.') {
        // No port, no db and no dot: "foo" is a database, "foo.bar" a host.
        (None, Some(name))
    } else {
        (Some(name), db)
    };
    if host.is_some() || port.is_some() {
        supplied.check_absent()?;
    }
    let mut conn = parse(&format!(
        "mongodb://{}:{}/{}",
        host.unwrap_or(supplied.host_or_default()),
        port.unwrap_or(supplied.port_or_default()),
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
