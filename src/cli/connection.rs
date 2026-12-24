//! Normalize positional addresses and apply command-line connection options.

use super::Cli;
use crate::connection_string::{encode_param, percent_decode, percent_encode, AddressError, ConnString};

pub(crate) fn build_conn_string(cli: &Cli) -> Result<ConnString, AddressError> {
    let mut conn =
        ConnString::from_address(cli.connection.as_deref().unwrap_or(""), cli.host.as_deref(), cli.port.as_deref())?;
    if cli.username.is_some() {
        conn.username.clone_from(&cli.username);
    }
    if cli.password.is_some() {
        conn.password.clone_from(&cli.password);
    }

    let encoded = |value: &Option<String>, encode: fn(&str) -> String| value.as_deref().map(encode);
    let flag = |value: bool| value.then(|| "true".to_owned());
    set_given(
        &mut conn,
        [
            ("authSource", encoded(&cli.auth_db, encode_param)),
            ("authMechanism", encoded(&cli.auth_mechanism, encode_param)),
        ],
    );
    if let Some(token) = &cli.aws_session_token {
        set_mechanism_property(&mut conn, "AWS_SESSION_TOKEN", token)?;
    }
    for (name, value) in [
        ("SERVICE_NAME", &cli.gssapi_service_name),
        ("SERVICE_REALM", &cli.sspi_realm_override),
        ("CANONICALIZE_HOST_NAME", &cli.sspi_hostname_canonicalization),
    ] {
        if let Some(value) = value.as_deref().filter(|value| !value.is_empty()) {
            set_mechanism_property(&mut conn, name, value)?;
        }
    }
    set_given(
        &mut conn,
        [
            ("tls", flag(cli.tls)),
            ("tlsCertificateKeyFile", encoded(&cli.tls_cert_key_file, percent_encode)),
            ("tlsCertificateKeyFilePassword", encoded(&cli.tls_cert_key_password, percent_encode)),
            ("tlsCAFile", encoded(&cli.tls_ca_file, percent_encode)),
            ("tlsAllowInvalidHostnames", flag(cli.tls_allow_invalid_hostnames)),
            ("tlsAllowInvalidCertificates", flag(cli.tls_allow_invalid_certificates)),
            ("tlsCRLFile", encoded(&cli.tls_crl_file, percent_encode)),
            ("retryWrites", cli.retry_writes.map(|retry| retry.to_string())),
        ],
    );
    if !conn.has("appName") {
        conn.set("appName", crate::connection_string::DEFAULT_APP_NAME);
    }
    Ok(conn)
}

/// Set the parameters that the command line gives, which are safe for a query string.
fn set_given<const N: usize>(conn: &mut ConnString, options: [(&str, Option<String>); N]) {
    for (name, value) in options {
        if let Some(value) = value {
            conn.set(name, &value);
        }
    }
}

fn set_mechanism_property(conn: &mut ConnString, key: &str, value: &str) -> Result<(), AddressError> {
    const OPTION: &str = "authMechanismProperties";
    if value.contains(',') {
        return Err(AddressError::InvalidInput(format!("{key} cannot contain a comma")));
    }
    let previous = conn.get(OPTION).map_or_default(percent_decode);
    let mut properties: Vec<&str> = previous
        .split(',')
        .filter(|property| !property.is_empty())
        .filter(|property| property.split_once(':').is_none_or(|(name, _)| name != key))
        .collect();
    let replacement = format!("{key}:{value}");
    properties.push(&replacement);
    conn.set(OPTION, &percent_encode(&properties.join(",")));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_authentication_properties_preserve_other_uri_properties() {
        let cli = Cli {
            connection: Some(
                "mongodb://example.com/?authMechanismProperties=AWS_SESSION_TOKEN%3Aold%2CSERVICE_REALM%3AEXAMPLE.COM"
                    .into(),
            ),
            aws_session_token: Some("example+/=".into()),
            gssapi_service_name: Some("mongodb".into()),
            ..Cli::default()
        };
        let conn = build_conn_string(&cli).unwrap();
        assert_eq!(
            conn.get("authMechanismProperties").map(percent_decode).as_deref(),
            Some("SERVICE_REALM:EXAMPLE.COM,AWS_SESSION_TOKEN:example+/=,SERVICE_NAME:mongodb"),
        );
        assert!(!conn.to_redacted().contains("example+/="));
    }

    #[test]
    fn sspi_options_are_authentication_properties() {
        let cli = Cli {
            sspi_realm_override: Some("EXAMPLE.COM".into()),
            sspi_hostname_canonicalization: Some("forward".into()),
            ..Cli::default()
        };
        assert_eq!(
            build_conn_string(&cli).unwrap().get("authMechanismProperties").map(percent_decode).as_deref(),
            Some("SERVICE_REALM:EXAMPLE.COM,CANONICALIZE_HOST_NAME:forward"),
        );
    }

    #[test]
    fn auth_property_value_cannot_inject_another_property() {
        let cli = Cli { aws_session_token: Some("test-token,SERVICE_HOST:example.com".into()), ..Cli::default() };
        let error = format!("{:?}", build_conn_string(&cli).err().unwrap());
        assert!(!error.contains("test-token"));
    }
}
