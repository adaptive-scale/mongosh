//! The SOCKS5 proxy that the environment names, as mongosh uses it.

use mongodb::options::{ClientOptions, ServerAddress, Socks5Proxy};
use url::Url;

use crate::connection_string::percent_decode;

/// Connect through the proxy of the environment, unless the connection string has one.
pub(super) fn apply(options: &mut ClientOptions) {
    let variable = |name: &str| {
        [name.to_owned(), name.to_lowercase()]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
    };
    if options.socks5_proxy.is_some() {
        return;
    }
    let Some(proxy) = variable("MONGODB_PROXY").or_else(|| variable("ALL_PROXY")).as_deref().and_then(parse) else {
        return;
    };
    let exceptions = variable("NO_PROXY").unwrap_or_default();
    let reachable = |address: &ServerAddress| match address {
        ServerAddress::Tcp { host, port } => !is_excepted(host, port.unwrap_or(27017), &exceptions),
        _ => false,
    };
    if options.hosts.iter().all(reachable) {
        options.socks5_proxy = Some(proxy);
    }
}

/// The driver supports SOCKS5 only, so this ignores HTTP proxies.
fn parse(address: &str) -> Option<Socks5Proxy> {
    let url = Url::parse(address).ok().filter(|url| matches!(url.scheme(), "socks5" | "socks5h"))?;
    let authentication = (!url.username().is_empty())
        .then(|| (percent_decode(url.username()), percent_decode(url.password().unwrap_or_default())));
    let host = url.host_str()?.trim_matches(['[', ']']).to_owned();
    Some(Socks5Proxy::builder().host(host).port(url.port()).authentication(authentication).build())
}

/// Whether NO_PROXY lists a host: exactly, as a domain, or with a port.
fn is_excepted(host: &str, port: u16, exceptions: &str) -> bool {
    let host = host.to_lowercase();
    exceptions.split([',', ' ']).filter(|entry| !entry.is_empty()).any(|entry| {
        let entry = entry.to_lowercase();
        let (name, only_port) = match entry.rsplit_once(':') {
            Some((name, digits)) if !name.contains(':') => (name, digits.parse::<u16>().ok()),
            _ => (entry.as_str(), None),
        };
        let name = name.trim_start_matches('*');
        let matches = name.is_empty() || if name.starts_with('.') { host.ends_with(name) } else { host == name };
        matches && only_port.is_none_or(|only| only == port)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_socks5_addresses_only() {
        let proxy = parse("socks5://me:p%40ss@[::1]:1081").unwrap();
        assert_eq!((proxy.host.as_str(), proxy.port), ("::1", Some(1081)));
        assert_eq!(proxy.authentication, Some(("me".to_owned(), "p@ss".to_owned())));
        assert_eq!(parse("socks5://proxy").unwrap().authentication, None);
        assert_eq!(parse("http://proxy:3128"), None);
    }

    #[test]
    fn exceptions_name_hosts_domains_and_ports() {
        for exceptions in ["db.example.com", "*", ".example.com", "*.example.com", "other, db.example.com:27017"] {
            assert!(is_excepted("DB.example.com", 27017, exceptions), "{exceptions}");
        }
        for exceptions in ["", "example.com", "db.example.com:1", ".other.com"] {
            assert!(!is_excepted("db.example.com", 27017, exceptions), "{exceptions}");
        }
    }
}
