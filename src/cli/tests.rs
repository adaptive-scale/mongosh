//! Tests of the command line and of the address that it leads to.

use super::*;

fn cli(args: &[&str]) -> Cli {
    parse(&args.iter().map(ToString::to_string).collect::<Vec<_>>()).unwrap()
}

fn uri(args: &[&str]) -> String {
    let mut conn = build_conn_string(&cli(args)).unwrap();
    conn.remove("appName");
    conn.to_uri()
}

#[test]
fn default_address() {
    assert_eq!(uri(&[]), "mongodb://127.0.0.1:27017/?directConnection=true&serverSelectionTimeoutMS=2000");
}

#[test]
fn host_and_port_options() {
    assert_eq!(
        uri(&["--host", "db.example.com", "--port", "27018"]),
        "mongodb://db.example.com:27018/?directConnection=true"
    );
}

#[test]
fn database_name_only() {
    assert_eq!(uri(&["foo"]), "mongodb://127.0.0.1:27017/foo?directConnection=true&serverSelectionTimeoutMS=2000");
}

#[test]
fn host_port_and_database() {
    assert_eq!(uri(&["192.168.0.5:9999/foo"]), "mongodb://192.168.0.5:9999/foo?directConnection=true");
    assert_eq!(uri(&["192.168.0.5/foo"]), "mongodb://192.168.0.5:27017/foo?directConnection=true");
}

#[test]
fn full_uri_conflicts_with_replica_set_and_multi_host_flags() {
    for host in ["rs0/mongo1,mongo2", "mongo1,mongo2"] {
        let error = build_conn_string(&cli(&["mongodb://alice:secret@server/test", "--host", host])).unwrap_err();
        let crate::connection_string::AddressError::InvalidInput(error) = error else {
            panic!("expected a host option conflict");
        };
        assert!(error.contains("cannot also specify --host or --port"));
        assert!(!error.contains("secret"));
    }
}

#[test]
fn full_uri_keeps_replica_set_discovery() {
    assert_eq!(uri(&["mongodb://a:1,b:2/db?replicaSet=rs"]), "mongodb://a:1,b:2/db?replicaSet=rs");
    assert_eq!(uri(&["mongodb+srv://cluster.example.com/db"]), "mongodb+srv://cluster.example.com/db");
}

#[test]
fn replica_set_host_option() {
    assert_eq!(uri(&["--host", "rs0/a:1,b:2"]), "mongodb://a:1,b:2/?replicaSet=rs0");
}

#[test]
fn credentials_are_encoded_and_redacted() {
    let conn =
        build_conn_string(&cli(&["-u", "ad min", "-p", "p@ss:w/rd", "--authenticationDatabase", "admin"])).unwrap();
    assert!(conn.to_uri().starts_with("mongodb://ad%20min:p%40ss%3Aw%2Frd@127.0.0.1:27017/?"));
    assert!(conn.to_uri().contains("authSource=admin"));
    assert!(conn.to_redacted().starts_with("mongodb://<credentials>@127.0.0.1:27017/?"));
}

#[test]
fn password_without_value_prompts() {
    let c = cli(&["-u", "admin", "-p", "--quiet"]);
    assert!(c.password_prompt && c.password.is_none() && c.quiet);
    let c = cli(&["-u", "admin", "-p", "secret"]);
    assert_eq!(c.password.as_deref(), Some("secret"));
}

#[test]
fn files_and_evals() {
    let c = cli(&["--eval", "1+1", "--eval=2", "script.js", "other.mongodb"]);
    assert_eq!(c.evals, vec!["1+1", "2"]);
    assert_eq!(c.files, vec!["script.js", "other.mongodb"]);
    assert!(c.connection.is_none());
    let c = cli(&["mydb", "script.js"]);
    assert_eq!(c.connection.as_deref(), Some("mydb"));
    assert_eq!(c.files, vec!["script.js"]);
}

#[test]
fn outer_quotes_are_stripped_like_mongosh() {
    assert_eq!(cli(&["--eval", "'hello'"]).evals, vec!["hello"]);
    assert_eq!(cli(&["--eval", "'a' + 'b'"]).evals, vec!["'a' + 'b'"]);
}

#[test]
fn go_mongosh_flag_spellings_still_work() {
    let c = cli(&["mongodb://h:1", "-quiet", "-eval", "1"]);
    assert_eq!(c.connection.as_deref(), Some("mongodb://h:1"));
    assert!(c.quiet);
    assert_eq!(c.evals, vec!["1"]);
}

#[test]
fn json_modes() {
    assert_eq!(cli(&["--json"]).json, Some(JsonMode::Canonical));
    assert_eq!(cli(&["--json=relaxed"]).json, Some(JsonMode::Relaxed));
    assert!(cli(&["--json=false"]).json.is_none());
}

#[test]
fn tls_options_go_into_the_connection_string() {
    assert_eq!(
        uri(&["--tls", "--tlsCAFile", "/ca dir/ca.pem", "--tlsCRLFile=/crl.pem", "--tlsAllowInvalidHostnames"]),
        "mongodb://127.0.0.1:27017/?directConnection=true&serverSelectionTimeoutMS=2000&tls=true&tlsCAFile=%2Fca%20dir%2Fca.pem&tlsAllowInvalidHostnames=true&tlsCRLFile=%2Fcrl.pem"
    );
    let c =
        cli(&["--tlsCertificateSelector", "subject=Jane", "--tlsDisabledProtocols", "TLS1_0,TLS1_1", "--tlsFIPSMode"]);
    assert_eq!(c.tls_certificate_selector.as_deref(), Some("subject=Jane"));
    assert_eq!(c.tls_disabled_protocols.as_deref(), Some("TLS1_0,TLS1_1"));
    assert!(c.tls_fips_mode);
    assert!(c.warnings.is_empty());
}

#[test]
fn ssl_spellings_are_deprecated_aliases() {
    let c = cli(&["--ssl", "--sslPEMKeyFile", "/k.pem", "--sslPEMKeyPassword", "pw", "--sslCAFile", "/ca.pem"]);
    assert!(c.tls);
    assert_eq!(c.tls_cert_key_file.as_deref(), Some("/k.pem"));
    assert_eq!(c.tls_cert_key_password.as_deref(), Some("pw"));
    assert_eq!(c.tls_ca_file.as_deref(), Some("/ca.pem"));
    assert_eq!(c.warnings[0], "WARNING: argument --ssl is deprecated and will be removed. Use --tls instead.");
    assert_eq!(
        c.warnings[1],
        "WARNING: argument --sslPEMKeyFile is deprecated and will be removed. Use --tlsCertificateKeyFile instead."
    );
}

#[test]
fn tls_key_password_is_redacted() {
    let conn = build_conn_string(&cli(&["--tls", "--tlsCertificateKeyFilePassword", "s3cret&x"])).unwrap();
    assert!(conn.to_uri().contains("tlsCertificateKeyFilePassword=s3cret%26x"));
    assert!(conn.to_redacted().contains("tlsCertificateKeyFilePassword=<credentials>"));
    assert!(!conn.to_redacted().contains("s3cret"));
}

#[test]
fn unknown_options_are_rejected() {
    assert!(parse(&["--bogus".to_string()]).is_err());
}
