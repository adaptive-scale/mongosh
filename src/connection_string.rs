//! MongoDB connection strings and their safe display forms.

use std::{
    collections::HashMap,
    fmt::{self, Write as _},
};

use crate::js::text::hex_digit;

mod address;
pub(crate) use address::AddressError;

pub(crate) const DEFAULT_APP_NAME: &str = concat!("mongo-sh+", env!("CARGO_PKG_VERSION"));

#[derive(Clone, PartialEq)]
pub(crate) struct ConnString {
    srv: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    hosts: String,
    database: String,
    params: Vec<(String, String)>,
}

/// A query pair with its original spelling and delimiters available for
/// forwarding to the driver. Empty pairs remain visible to the caller.
pub(crate) struct Parameter<'a> {
    pub raw: &'a str,
    pub name: &'a str,
    pub value: &'a str,
}

pub(crate) fn split_query(uri: &str) -> (&str, Option<&str>) {
    uri.split_once('?').map_or((uri, None), |(base, query)| (base, Some(query)))
}

pub(crate) fn parameters(query: &str) -> impl Iterator<Item = Parameter<'_>> {
    query.split('&').map(|raw| {
        let (name, value) = raw.split_once('=').unwrap_or((raw, ""));
        Parameter { raw, name, value }
    })
}

#[derive(Default)]
pub(crate) struct ReadOptions {
    pub preference: Vec<String>,
    pub tags: Vec<String>,
    pub max_staleness: Vec<String>,
    pub concern: Vec<String>,
}

impl ReadOptions {
    pub(crate) fn from_uri(uri: &str) -> Self {
        let mut options = Self::default();
        for pair in parameters(split_query(uri).1.unwrap_or("")) {
            let values = match pair.name.to_ascii_lowercase().as_str() {
                "readpreference" => &mut options.preference,
                "readpreferencetags" => &mut options.tags,
                "maxstalenessseconds" => &mut options.max_staleness,
                "readconcernlevel" => &mut options.concern,
                _ => continue,
            };
            values.push(percent_decode(&pair.value.replace('+', " ")));
        }
        options
    }
}

pub(crate) fn percent_encode(input: &str) -> String {
    encode(input, false)
}

/// Query encoding leaves endpoint and tag delimiters intact and uses '+' for spaces.
pub(crate) fn encode_param(input: &str) -> String {
    encode(input, true)
}

fn encode(input: &str, query: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved || query && matches!(byte, b':' | b',' | b'/' | b'@') {
            out.push(char::from(byte));
        } else if query && byte == b' ' {
            out.push('+');
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

pub(crate) fn percent_decode(input: &str) -> String {
    String::from_utf8_lossy(&percent_bytes(input, false).expect("lenient decoding cannot fail")).into_owned()
}

fn percent_bytes(input: &str, strict: bool) -> Result<Vec<u8>, &'static str> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if let (Some(hi), Some(lo)) =
                (bytes.get(i + 1).copied().and_then(hex_digit), bytes.get(i + 2).copied().and_then(hex_digit))
            {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
            if strict {
                return Err("URI malformed");
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Ok(out)
}

fn decode_credentials(input: &str) -> Result<String, &'static str> {
    String::from_utf8(percent_bytes(input, true)?).map_err(|_| "URI malformed")
}

fn query_options(query: &str) -> Result<Vec<(String, String)>, String> {
    let mut singles = HashMap::new();
    let mut options = Vec::new();
    for pair in parameters(query).filter(|pair| !pair.raw.is_empty()) {
        let name = pair.name.to_ascii_lowercase();
        let tls_switch = matches!(name.as_str(), "tls" | "ssl");
        // Tag sets are intentionally repeatable and their order matters.
        if name != "readpreferencetags" {
            if let Some(previous) = singles.insert(name, pair.value) {
                if percent_decode(previous) != percent_decode(pair.value) {
                    let message = if tls_switch {
                        "All values of tls/ssl must be the same."
                    } else {
                        "Conflicting values for a repeated connection string option"
                    };
                    return Err(message.into());
                }
                continue;
            }
        }
        options.push((pair.name.to_owned(), pair.value.to_owned()));
    }
    Ok(options)
}

impl ConnString {
    pub(crate) fn parse(uri: &str) -> Result<ConnString, String> {
        let (srv, rest) = if let Some(rest) = uri.strip_prefix("mongodb+srv://") {
            (true, rest)
        } else if let Some(rest) = uri.strip_prefix("mongodb://") {
            (false, rest)
        } else {
            return Err(format!("Invalid connection string \"{}\"", redact_input(uri)));
        };
        // The first @ ends the credentials wherever it is. A password with an
        // unescaped / or ? must not be taken for a host list and displayed.
        let (userinfo, rest) = rest.split_once('@').map_or((None, rest), |(userinfo, rest)| (Some(userinfo), rest));
        let (rest, query) = split_query(rest);
        let (hosts, database) = rest.split_once('/').unwrap_or((rest, ""));
        if hosts.is_empty() {
            return Err(format!("Protocol and host list are required in {:?}", redact_input(uri)));
        }
        let (username, password) = match userinfo {
            Some(info) => {
                let (user, password) = info.split_once(':').map_or((info, None), |(user, pass)| (user, Some(pass)));
                const RESERVED: [char; 7] = [':', '/', '?', '#', '[', ']', '@'];
                if user.contains(RESERVED) {
                    return Err("Username contains unescaped characters".into());
                }
                if password.is_some_and(|pass| pass.contains(RESERVED)) || hosts.contains('@') {
                    return Err("Password contains unescaped characters".into());
                }
                (Some(decode_credentials(user)?), password.map(decode_credentials).transpose()?)
            }
            None => (None, None),
        };
        let params = query_options(query.unwrap_or(""))?;
        Ok(ConnString {
            srv,
            username: username.filter(|u| !u.is_empty()),
            password,
            hosts: hosts.to_string(),
            database: database.to_string(),
            params,
        })
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.params.iter().any(|(k, _)| k.eq_ignore_ascii_case(key))
    }

    pub(crate) fn parameters(&self) -> impl Iterator<Item = (&str, &str)> {
        self.params.iter().map(|(key, value)| (key.as_str(), value.as_str()))
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }

    /// Set a parameter, replacing an existing one. `value` must already be
    /// safe to place in a query string.
    pub(crate) fn set(&mut self, key: &str, value: &str) {
        match self.params.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            Some(entry) => entry.1 = value.to_string(),
            None => self.params.push((key.to_string(), value.to_string())),
        }
    }

    pub(crate) fn remove(&mut self, key: &str) {
        self.params.retain(|(name, _)| !name.eq_ignore_ascii_case(key));
    }

    fn render(&self, credentials: Option<String>, redact: bool) -> String {
        let mut out = String::from(if self.srv { "mongodb+srv://" } else { "mongodb://" });
        if let Some(credentials) = credentials {
            out.push_str(&credentials);
            out.push('@');
        }
        out.push_str(&self.hosts);
        out.push('/');
        out.push_str(&self.database);
        for (index, (name, value)) in self.params.iter().enumerate() {
            out.push(if index == 0 { '?' } else { '&' });
            out.push_str(name);
            out.push('=');
            out.push_str(if redact && sensitive_option(name, value) { "<credentials>" } else { value });
        }
        out
    }

    /// The string handed to the driver.
    pub(crate) fn to_uri(&self) -> String {
        let credentials = self.username.as_ref().map(|user| match &self.password {
            Some(password) => format!("{}:{}", percent_encode(user), percent_encode(password)),
            None => percent_encode(user),
        });
        self.render(credentials, false)
    }

    /// The string shown to the user, with credentials (and the TLS key
    /// password) hidden.
    pub(crate) fn to_redacted(&self) -> String {
        self.render(self.username.as_ref().map(|_| "<credentials>".to_string()), true)
    }

    pub(crate) fn set_tls_key_password(&mut self, password: &str) {
        self.set("tlsCertificateKeyFilePassword", &percent_encode(password));
    }

    pub(crate) fn is_srv(&self) -> bool {
        self.srv
    }

    pub(crate) fn database(&self) -> String {
        percent_decode(&self.database)
    }

    pub(crate) fn clear_database(&mut self) {
        self.database.clear();
    }

    pub(crate) fn hosts(&self) -> impl Iterator<Item = &str> {
        self.hosts.split(',')
    }

    pub(crate) fn all_hosts_loopback(&self) -> bool {
        !self.srv
            && self.hosts().all(|address| {
                let host = if let Some(bracketed) = address.strip_prefix('[') {
                    bracketed.split_once(']').map_or(bracketed, |(host, _)| host)
                } else {
                    address.rsplit_once(':').map_or(address, |(host, _)| host)
                };
                host.eq_ignore_ascii_case("localhost")
                    || host.parse::<std::net::IpAddr>().is_ok_and(|address| address.is_loopback())
                    || host == "0.0.0.0"
            })
    }

    /// The hosts that this address can lead to, as patterns for the driver.
    pub(crate) fn trusted_endpoints(&self) -> Vec<String> {
        let pattern = |address: &str| {
            if let Some(bracketed) = address.strip_prefix('[') {
                return bracketed.split_once(']').map_or(bracketed, |(host, _)| host).to_owned();
            }
            let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
            match host.split_once('.') {
                // The SRV record of a.example.com lists hosts in example.com.
                Some((_, domain)) if self.srv => format!("*.{domain}"),
                _ => host.to_owned(),
            }
        };
        self.hosts().map(pattern).collect()
    }

    pub(crate) fn needs_password(&self) -> bool {
        if self.username.is_none() || self.password.is_some() {
            return false;
        }
        let mechanism = self.get("authMechanism").unwrap_or("").to_ascii_uppercase();
        !matches!(mechanism.as_str(), "GSSAPI" | "MONGODB-X509" | "MONGODB-AWS" | "MONGODB-OIDC")
    }
}

impl fmt::Debug for ConnString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("ConnString").field(&self.to_redacted()).finish()
    }
}

fn sensitive_option(name: &str, value: &str) -> bool {
    let name = percent_decode(name);
    if ["tlsCertificateKeyFilePassword", "sslPEMKeyPassword", "awsIamSessionToken"]
        .iter()
        .any(|key| name.eq_ignore_ascii_case(key))
    {
        return true;
    }
    name.eq_ignore_ascii_case("authMechanismProperties")
        && percent_decode(value).split(',').any(|property| {
            property.split_once(':').is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("AWS_SESSION_TOKEN"))
        })
}

/// Keep secrets out of diagnostics even when parsing fails before a ConnString exists.
pub(crate) fn redact_input(input: &str) -> String {
    let (main, query) = split_query(input);
    let (scheme, address) = if let Some(index) = main.find("://") { main.split_at(index + 3) } else { ("", main) };
    // This @ may end a password with an unescaped ?, so no part is safe to show.
    if query.is_some_and(|query| query.contains('@')) {
        return format!("{scheme}<credentials>");
    }
    let mut result = String::from(scheme);
    if let Some((_, rest)) = address.rsplit_once('@') {
        result.push_str("<credentials>@");
        result.push_str(rest);
    } else {
        result.push_str(address);
    }
    if let Some(query) = query {
        result.push('?');
        for (index, param) in parameters(query).enumerate() {
            if index != 0 {
                result.push('&');
            }
            if param.raw.contains('=') && sensitive_option(param.name, param.value) {
                result.push_str(param.name);
                result.push_str("=<credentials>");
            } else {
                result.push_str(param.raw);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_redacted_from_display_and_debug_output() {
        let connection = ConnString::parse(
            "mongodb://alice:secret@example.com/?authMechanismProperties=AWS_SESSION_TOKEN%3Aaws-secret&tlsCertificateKeyFilePassword=tls-secret&appName=test",
        ).unwrap();
        let redacted = connection.to_redacted();
        assert_eq!(redacted, "mongodb://<credentials>@example.com/?authMechanismProperties=<credentials>&tlsCertificateKeyFilePassword=<credentials>&appName=test");
        assert!(!format!("{connection:?}").contains("secret"));
        assert!(connection.to_uri().contains("aws-secret"));
    }

    #[test]
    fn trusts_the_servers_of_an_address() {
        for (uri, trusted) in [
            ("mongodb://a.example.com:27018,b", vec!["a.example.com", "b"]),
            ("mongodb://[::1]:27017/", vec!["::1"]),
            ("mongodb+srv://cluster.example.com/", vec!["*.example.com"]),
        ] {
            assert_eq!(ConnString::parse(uri).unwrap().trusted_endpoints(), trusted);
        }
    }

    #[test]
    fn parse_errors_redact_secrets_in_malformed_inputs() {
        let error = ConnString::parse("mongodb://alice:secret@/?tlsCertificateKeyFilePassword=tls-secret").unwrap_err();
        assert!(!error.contains("secret"));
        assert!(error.contains("mongodb://<credentials>@/"));
    }

    #[test]
    fn unescaped_delimiters_never_expose_part_of_a_password() {
        for delimiter in ["/", "?", "#", "@", ":"] {
            for (scheme, host) in [
                ("mongodb://", "host/"),
                ("mongodb+srv://", "host/"),
                ("mongodb://", "/"),
                ("other://", "host"),
                ("", "host"),
            ] {
                let uri = format!("{scheme}alice:first{delimiter}second@{host}");
                let error = ConnString::parse(&uri).unwrap_err();
                assert!(!error.contains("first") && !error.contains("second"), "{error}");
            }
        }
        let connection = ConnString::parse("mongodb://alice:secret@host/db?appName=a@b").unwrap();
        assert_eq!(connection.to_redacted(), "mongodb://<credentials>@host/db?appName=a@b");
    }

    #[test]
    fn identical_singleton_options_are_deduplicated_in_order() {
        let connection = ConnString::parse(
            "mongodb://host/?authSource=%61dmin&AUTHSOURCE=admin&readPreferenceTags=dc:one&ReadPreferenceTags=dc:two",
        )
        .unwrap();
        assert_eq!(
            connection.to_uri(),
            "mongodb://host/?authSource=%61dmin&readPreferenceTags=dc:one&ReadPreferenceTags=dc:two"
        );
    }

    #[test]
    fn conflicting_singleton_options_are_rejected_without_showing_values() {
        let error = ConnString::parse(
            "mongodb://host/?authMechanismProperties=AWS_SESSION_TOKEN:first-secret&AUTHMECHANISMPROPERTIES=AWS_SESSION_TOKEN:other-secret",
        )
        .unwrap_err();
        assert_eq!(error, "Conflicting values for a repeated connection string option");
    }
}
