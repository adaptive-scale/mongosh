//! Command-line options and positional arguments, following mongosh's rules (`mongosh [options] [db address] [file names]`).

mod connection;

pub(crate) use connection::build_conn_string;

pub const USAGE: &str = r#"
  $ mongo-sh [options] [db address] [file names (ending in .js or .mongodb)]

  Options:

    -h, --help                                 Show this usage information
    -f, --file [arg]                           Load the specified mongosh script
        --host [arg]                           Server to connect to
        --port [arg]                           Port to connect to
        --build-info                           Show build information
        --version                              Show version information
        --quiet                                Silence output from the shell during the connection process
        --shell                                Run the shell after executing files
        --nodb                                 Don't connect to mongod on startup - no 'db address' [arg] expected
        --norc                                 Will not run the '.mongoshrc.js' file on start up
        --eval [arg]                           Evaluate javascript
        --json[=canonical|relaxed]             Print result of --eval as Extended JSON, including errors
        --retryWrites[=true|false]             Automatically retry write operations upon transient network errors (Default: true)
        --deep-inspect[=true|false]            Force full depth inspection of server results (default: true if in interactive mode)

  Authentication Options:

    -u, --username [arg]                       Username for authentication
    -p, --password [arg]                       Password for authentication
        --authenticationDatabase [arg]         User source (defaults to dbname)
        --authenticationMechanism [arg]        Authentication mechanism
        --awsIamSessionToken [arg]             AWS IAM Temporary Session Token ID
        --gssapiServiceName [arg]              Service name to use when authenticating using GSSAPI/Kerberos

  TLS Options:

        --tls                                  Use TLS for all connections
        --tlsCertificateKeyFile [arg]          PEM certificate/key file for TLS
        --tlsCertificateKeyFilePassword [arg]  Password for key in PEM file for TLS
        --tlsCAFile [arg]                      Certificate Authority file for TLS
        --tlsAllowInvalidHostnames             Allow connections to servers with non-matching hostnames
        --tlsAllowInvalidCertificates          Allow connections to servers with invalid certificates
        --tlsCertificateSelector [arg]         TLS Certificate in system store (Windows and macOS only)
        --tlsCRLFile [arg]                     Specifies the .pem file that contains the Certificate Revocation List
        --tlsDisabledProtocols [arg]           Comma separated list of TLS protocols to disable [TLS1_0,TLS1_1,TLS1_2]
        --tlsFIPSMode                          Enable the system TLS library's FIPS mode

  API version options:

        --apiVersion [arg]                     Specifies the API version to connect with
        --apiStrict                            Use strict API version mode
        --apiDeprecationErrors                 Fail deprecated commands for the specified API version

  DB Address Examples:

        foo                                    Foo database on local machine
        192.168.0.5/foo                        Foo database on 192.168.0.5 machine
        192.168.0.5:9999/foo                   Foo database on 192.168.0.5 machine on port 9999
        mongodb://192.168.0.5:9999/foo         Connection string URI can also be used

  File Names:

        A list of files to run. Files must end in .js and will exit after unless --shell is specified.

  Examples:

        Start mongo-sh using 'ships' database on specified connection string:
        $ mongo-sh mongodb://192.168.0.5:9999/ships

  For more information on usage: https://github.com/adaptive-scale/mongo-sh
"#;

#[derive(Default, Debug, Clone)]
pub struct Cli {
    pub help: bool,
    pub version: bool,
    pub build_info: bool,
    pub quiet: bool,
    pub quiet_explicit: bool,
    pub verbose: bool,
    pub shell: bool,
    pub nodb: bool,
    pub norc: bool,
    pub evals: Vec<String>,
    pub files: Vec<String>,
    pub host: Option<String>,
    pub port: Option<String>,
    pub connection: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// `-p` was given without a value: ask for the password.
    pub password_prompt: bool,
    pub auth_db: Option<String>,
    pub auth_mechanism: Option<String>,
    pub aws_session_token: Option<String>,
    pub gssapi_service_name: Option<String>,
    pub tls: bool,
    pub tls_cert_key_file: Option<String>,
    pub tls_cert_key_password: Option<String>,
    pub tls_ca_file: Option<String>,
    pub tls_allow_invalid_hostnames: bool,
    pub tls_allow_invalid_certificates: bool,
    pub tls_certificate_selector: Option<String>,
    pub tls_crl_file: Option<String>,
    pub tls_disabled_protocols: Option<String>,
    pub tls_fips_mode: bool,
    /// Deprecation warnings for the `--ssl*` spellings, printed at startup.
    pub warnings: Vec<String>,
    pub api_version: Option<String>,
    pub api_strict: Option<bool>,
    pub api_deprecation_errors: Option<bool>,
    /// `canonical` or `relaxed` when --json is set.
    pub json: Option<String>,
    pub retry_writes: Option<bool>,
    pub deep_inspect: Option<bool>,
    pub(crate) browser_missing: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Flag,
    /// Takes a value, from `--opt=value` or the next argument.
    Value,
    /// Value is optional and only read from `--opt=value`.
    OptionalValue,
    /// Value is optional; the next argument is used unless it is an option.
    OptionalNext,
}

const OPTIONS: &[(&str, Kind)] = &[
    ("help", Kind::Flag),
    ("version", Kind::Flag),
    ("build-info", Kind::Flag),
    ("buildInfo", Kind::Flag),
    ("quiet", Kind::Flag),
    ("verbose", Kind::Flag),
    ("browser", Kind::OptionalNext),
    ("locale", Kind::Value),
    ("shell", Kind::Flag),
    ("nodb", Kind::Flag),
    ("norc", Kind::Flag),
    ("eval", Kind::Value),
    ("file", Kind::Value),
    ("host", Kind::Value),
    ("port", Kind::Value),
    ("username", Kind::Value),
    ("password", Kind::OptionalNext),
    ("authenticationDatabase", Kind::Value),
    ("authenticationMechanism", Kind::Value),
    ("awsIamSessionToken", Kind::Value),
    ("gssapiServiceName", Kind::Value),
    ("tls", Kind::Flag),
    ("tlsCertificateKeyFile", Kind::Value),
    ("tlsCertificateKeyFilePassword", Kind::Value),
    ("tlsCAFile", Kind::Value),
    ("tlsAllowInvalidHostnames", Kind::Flag),
    ("tlsAllowInvalidCertificates", Kind::Flag),
    ("tlsCertificateSelector", Kind::Value),
    ("tlsCRLFile", Kind::Value),
    ("tlsDisabledProtocols", Kind::Value),
    ("tlsFIPSMode", Kind::Flag),
    ("ssl", Kind::Flag),
    ("sslPEMKeyFile", Kind::Value),
    ("sslPEMKeyPassword", Kind::Value),
    ("sslCAFile", Kind::Value),
    ("sslAllowInvalidHostnames", Kind::Flag),
    ("sslAllowInvalidCertificates", Kind::Flag),
    ("sslCertificateSelector", Kind::Value),
    ("sslCRLFile", Kind::Value),
    ("sslDisabledProtocols", Kind::Value),
    ("sslFIPSMode", Kind::Flag),
    ("apiVersion", Kind::Value),
    ("apiStrict", Kind::Flag),
    ("apiDeprecationErrors", Kind::Flag),
    ("json", Kind::OptionalValue),
    ("retryWrites", Kind::OptionalValue),
    ("deep-inspect", Kind::OptionalValue),
    ("deepInspect", Kind::OptionalValue),
];

fn lookup(name: &str) -> Option<(&'static str, Kind)> {
    OPTIONS.iter().find(|(n, _)| *n == name).copied()
}

/// mongosh's deprecated `--ssl*` spellings and the options that replace them.
fn deprecated_replacement(name: &str) -> Option<&'static str> {
    Some(match name {
        "ssl" => "tls",
        "sslPEMKeyFile" => "tlsCertificateKeyFile",
        "sslPEMKeyPassword" => "tlsCertificateKeyFilePassword",
        "sslCAFile" => "tlsCAFile",
        "sslAllowInvalidHostnames" => "tlsAllowInvalidHostnames",
        "sslAllowInvalidCertificates" => "tlsAllowInvalidCertificates",
        "sslCertificateSelector" => "tlsCertificateSelector",
        "sslCRLFile" => "tlsCRLFile",
        "sslDisabledProtocols" => "tlsDisabledProtocols",
        "sslFIPSMode" => "tlsFIPSMode",
        _ => return None,
    })
}

/// mongosh's argument parser drops one pair of matching outer quotes from
/// string values, which is what makes `--eval 'db.c.find()'` work from shells
/// that do not treat single quotes as quoting (cmd.exe).
///
/// mongosh also strips `'a' + 'b'` down to `a' + 'b` and then fails with a
/// syntax error. That case is left intact here: the quotes are only dropped
/// when they enclose the whole value.
fn strip_outer_quotes(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && (bytes[0] == b'"' || bytes[0] == b'\'') && bytes[bytes.len() - 1] == bytes[0] {
        let inner = &value[1..value.len() - 1];
        if !inner.contains(bytes[0] as char) {
            return inner.to_string();
        }
    }
    value.to_string()
}

fn parse_bool(name: &str, value: &str) -> Result<bool, String> {
    match value {
        "true" | "1" | "" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(format!("Error parsing command line: --{name} expects true or false, got '{other}'")),
    }
}

pub fn parse(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        i += 1;

        if arg == "--" {
            positionals.extend(args[i..].iter().cloned());
            break;
        }

        let (name, inline): (String, Option<String>) = if let Some(rest) = arg.strip_prefix("--") {
            match rest.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (rest.to_string(), None),
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            let rest = &arg[1..];
            let (n, v) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (rest, None),
            };
            let long = match n {
                "h" => "help",
                "f" => "file",
                "u" => "username",
                "p" => "password",
                // Single-dash long options (`-eval`) are how go-mongosh 1.x
                // spelled them; keep accepting them.
                other if lookup(other).is_some() => other,
                _ => return Err(format!("Error parsing command line: unrecognized option: {arg}")),
            };
            (long.to_string(), v)
        } else {
            positionals.push(arg.clone());
            continue;
        };

        let Some((mut name, kind)) = lookup(&name) else {
            return Err(format!("Error parsing command line: unrecognized option: {arg}"));
        };
        if let Some(replacement) = deprecated_replacement(name) {
            cli.warnings.push(format!(
                "WARNING: argument --{name} is deprecated and will be removed. Use --{replacement} instead."
            ));
            name = replacement;
        }

        let value: Option<String> = match kind {
            Kind::Flag => inline,
            Kind::OptionalValue => inline,
            Kind::Value => match inline {
                Some(v) => Some(v),
                // An option left without a value is ignored, as mongosh does.
                None => match args.get(i) {
                    Some(next) => {
                        i += 1;
                        Some(next.clone())
                    }
                    None => continue,
                },
            },
            Kind::OptionalNext => match inline {
                Some(v) => Some(v),
                None => match args.get(i) {
                    Some(next) if !next.starts_with('-') => {
                        i += 1;
                        Some(next.clone())
                    }
                    _ => None,
                },
            },
        };
        let text = value.as_deref().map(strip_outer_quotes);
        let flag = |v: &Option<String>| parse_bool(name, v.as_deref().unwrap_or(""));

        match name {
            "help" => cli.help = flag(&text)?,
            "version" => cli.version = flag(&text)?,
            "build-info" | "buildInfo" => cli.build_info = flag(&text)?,
            "quiet" => {
                cli.quiet = flag(&text)?;
                cli.quiet_explicit = true;
            }
            "verbose" => cli.verbose = flag(&text)?,
            "browser" => cli.browser_missing = text.as_deref().is_none_or(str::is_empty),
            // mongosh accepts --locale without changing the JS runtime locale.
            "locale" => (),
            "shell" => cli.shell = flag(&text)?,
            "nodb" => cli.nodb = flag(&text)?,
            "norc" => cli.norc = flag(&text)?,
            "eval" => cli.evals.push(text.unwrap_or_default()),
            "file" => cli.files.push(text.unwrap_or_default()),
            "host" => cli.host = text,
            "port" => cli.port = text,
            "username" => cli.username = text,
            "password" => match text {
                Some(p) => cli.password = Some(p),
                None => cli.password_prompt = true,
            },
            "authenticationDatabase" => cli.auth_db = text,
            "authenticationMechanism" => cli.auth_mechanism = text,
            "awsIamSessionToken" => cli.aws_session_token = text,
            "gssapiServiceName" => cli.gssapi_service_name = text,
            "tls" => cli.tls = flag(&text)?,
            "tlsCertificateKeyFile" => cli.tls_cert_key_file = text,
            "tlsCertificateKeyFilePassword" => cli.tls_cert_key_password = text,
            "tlsCAFile" => cli.tls_ca_file = text,
            "tlsAllowInvalidHostnames" => cli.tls_allow_invalid_hostnames = flag(&text)?,
            "tlsAllowInvalidCertificates" => cli.tls_allow_invalid_certificates = flag(&text)?,
            "tlsCertificateSelector" => cli.tls_certificate_selector = text,
            "tlsCRLFile" => cli.tls_crl_file = text,
            "tlsDisabledProtocols" => cli.tls_disabled_protocols = text,
            "tlsFIPSMode" => cli.tls_fips_mode = flag(&text)?,
            "apiVersion" => cli.api_version = text.filter(|version| !version.is_empty()),
            "apiStrict" => cli.api_strict = Some(flag(&text)?),
            "apiDeprecationErrors" => cli.api_deprecation_errors = Some(flag(&text)?),
            "json" => {
                let mode = text.unwrap_or_else(|| "canonical".into());
                cli.json = match mode.as_str() {
                    "false" => None,
                    "" | "true" | "canonical" => Some("canonical".to_string()),
                    "relaxed" => Some("relaxed".to_string()),
                    other => {
                        return Err(format!(
                            "Error parsing command line: --json must be 'canonical' or 'relaxed', got '{other}'"
                        ))
                    }
                };
            }
            "retryWrites" => cli.retry_writes = Some(flag(&text)?),
            "deep-inspect" | "deepInspect" => cli.deep_inspect = Some(flag(&text)?),
            _ => unreachable!("option table and match arms are kept in sync"),
        }
    }

    if positionals.iter().any(|arg| arg == "-") {
        return Err("Error parsing command line: unrecognized option: -".into());
    }

    // The first positional is the db address unless it names a script.
    let mut positionals = positionals.into_iter();
    if !cli.nodb && cli.connection.is_none() {
        if let Some(first) = positionals.next() {
            if is_connection_specifier(&first) {
                cli.connection = Some(first);
            } else {
                cli.files.push(first);
            }
        }
    }
    cli.files.extend(positionals);
    Ok(cli)
}

impl Cli {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.browser_missing {
            return Err("MongoshUnimplementedError: [COMMON-10001] --browser can only be true or a string".into());
        }
        if self.json.is_some() && (self.evals.is_empty() || self.shell || !self.files.is_empty()) {
            return Err(
                "MongoshRuntimeError: Cannot use --json without --eval or with --shell or with extra files".into()
            );
        }
        if self.nodb
            && (self.retry_writes.is_some()
                || [
                    &self.username,
                    &self.password,
                    &self.auth_db,
                    &self.auth_mechanism,
                    &self.aws_session_token,
                    &self.gssapi_service_name,
                ]
                .into_iter()
                .any(|value| value.as_ref().is_some_and(|text| !text.is_empty())))
        {
            return Err("MongoParseError: Invalid connection string \"\"".into());
        }
        match self.api_version.as_deref() {
            Some("1") => {}
            Some(version) => {
                return Err(format!(
                    "MongoParseError: Invalid server API version={version}; must be in the following enum: [\"1\"]"
                ))
            }
            None if self.api_strict.is_some() || self.api_deprecation_errors.is_some() => {
                return Err("MongoParseError: Invalid `serverApi` property; must specify a version from the following enum: [\"1\"]".into());
            }
            None => {}
        }
        Ok(())
    }
}

fn is_connection_specifier(arg: &str) -> bool {
    arg.starts_with("mongodb://")
        || arg.starts_with("mongodb+srv://")
        || !(arg.ends_with(".js") || arg.ends_with(".mongodb"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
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
        assert_eq!(cli(&["--json"]).json.as_deref(), Some("canonical"));
        assert_eq!(cli(&["--json=relaxed"]).json.as_deref(), Some("relaxed"));
        assert!(cli(&["--json=false"]).json.is_none());
    }

    #[test]
    fn tls_options_go_into_the_connection_string() {
        assert_eq!(
            uri(&["--tls", "--tlsCAFile", "/ca dir/ca.pem", "--tlsCRLFile=/crl.pem", "--tlsAllowInvalidHostnames"]),
            "mongodb://127.0.0.1:27017/?directConnection=true&serverSelectionTimeoutMS=2000&tls=true&tlsCAFile=%2Fca%20dir%2Fca.pem&tlsAllowInvalidHostnames=true&tlsCRLFile=%2Fcrl.pem"
        );
        let c = cli(&[
            "--tlsCertificateSelector",
            "subject=Jane",
            "--tlsDisabledProtocols",
            "TLS1_0,TLS1_1",
            "--tlsFIPSMode",
        ]);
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
}
