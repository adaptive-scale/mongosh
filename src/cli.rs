//! Command-line options and positional arguments, following mongosh's rules (`mongosh [options] [db address] [file names]`).

mod connection;

use mongodb::mongocrypt::ctx::KmsProvider;

use crate::{
    native::EncryptionOptions,
    oidc::{self, Browser},
    settings::ServerApi,
};

pub(crate) use connection::build_conn_string;

pub(crate) const USAGE: &str = r"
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
        --skipStartupWarnings                  Skip warnings from the server at startup
        --ipv6                                 Accept the legacy IPv6 switch. IPv6 is available by default.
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
        --sspiHostnameCanonicalization [arg]   Specify the SSPI hostname canonicalization (none or forward, available on Windows)
        --sspiRealmOverride [arg]              Specify the SSPI server realm (available on Windows)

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

  FLE Options:

        --awsAccessKeyId [arg]                 AWS Access Key for FLE Amazon KMS
        --awsSecretAccessKey [arg]             AWS Secret Key for FLE Amazon KMS
        --awsSessionToken [arg]                Optional AWS Session Token ID
        --kmsURL [arg]                         Endpoint of the AWS KMS for new data keys that do not name one
        --keyVaultNamespace [arg]              database.collection to store encrypted FLE parameters
        --cryptSharedLibPath [arg]             MongoDB's crypt_shared library, for automatic encryption

  OIDC auth options:

        --oidcFlows [arg]                      Supported OIDC auth flows [auth-code,device-auth] (default: auth-code)
        --oidcRedirectUri [arg]                Local auth code flow redirect URL [http://localhost:27097/redirect]
        --oidcTrustedEndpoint                  Treat the cluster/database as a trusted endpoint
        --oidcIdTokenAsAccessToken             Use ID tokens in place of access tokens for auth
        --oidcDumpTokens[=mode]                Debug OIDC by printing tokens to the output [redacted|include-secrets]
        --oidcNoNonce                          Don't send a nonce argument in the OIDC auth request
        --browser [arg]                        Command that opens the browser to sign in, or false for none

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

  For more information on usage: https://github.com/adaptive-scale/mongosh
";

#[derive(Default)]
pub(crate) struct Cli {
    pub help: bool,
    pub version: bool,
    pub build_info: bool,
    pub quiet: bool,
    pub quiet_explicit: bool,
    pub verbose: bool,
    pub shell: bool,
    pub nodb: bool,
    pub norc: bool,
    pub skip_startup_warnings: bool,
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
    pub sspi_hostname_canonicalization: Option<String>,
    pub sspi_realm_override: Option<String>,
    /// The credentials of the AWS key management service, by their names in its options.
    pub aws_kms: Vec<(&'static str, String)>,
    pub kms_url: Option<String>,
    pub key_vault_namespace: Option<String>,
    pub crypt_shared_path: Option<String>,
    pub oidc: oidc::Options,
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
    pub json: Option<JsonMode>,
    pub retry_writes: Option<bool>,
    pub deep_inspect: Option<bool>,
    pub(crate) browser_missing: bool,
}

mod options;
use options::{Kind, OptionId, OptionToken};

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

#[derive(Debug)]
pub(crate) enum ParseError {
    Usage(String),
    Invalid(&'static str),
}

impl From<String> for ParseError {
    fn from(message: String) -> Self {
        Self::Usage(message)
    }
}

pub(crate) fn parse(args: &[String]) -> Result<Cli, ParseError> {
    let mut cli = Cli::default();
    let mut positionals = Vec::new();
    let mut arguments = args.iter().map(String::as_str).peekable();

    while let Some(argument) = arguments.next() {
        if argument == "--" {
            positionals.extend(arguments);
            break;
        }
        let Some(token) = OptionToken::parse(argument)? else {
            positionals.push(argument);
            continue;
        };
        let name = token.spec.diagnostic_name(token.spelling);
        if token.spec.deprecated == Some(token.spelling) {
            cli.warnings.push(format!(
                "WARNING: argument --{} is deprecated and will be removed. Use --{name} instead.",
                token.spelling,
            ));
        }

        let value = match (token.inline, token.spec.kind) {
            (Some(value), _) => Some(value),
            (None, _) if matches!(token.spec.id, OptionId::Json) => arguments.next_if(|next| !next.starts_with('-')),
            (None, Kind::Flag | Kind::OptionalValue) => None,
            (None, Kind::Value) => {
                // A required value missing at EOF leaves the option unapplied.
                let Some(next) = arguments.next() else { continue };
                Some(next)
            }
            (None, Kind::OptionalNext) => arguments.next_if(|next| !next.starts_with('-')),
        };
        cli.apply_option(token.spec.id, name, value.map(strip_outer_quotes))?;
    }

    if positionals.contains(&"-") {
        return Err(ParseError::Usage("Error parsing command line: unrecognized option: -".into()));
    }

    // The first positional is the db address unless it names a script.
    let mut positionals = positionals.into_iter();
    if !cli.nodb && cli.connection.is_none() {
        if let Some(first) = positionals.next() {
            if is_connection_specifier(first) {
                cli.connection = Some(first.to_owned());
            } else {
                cli.files.push(first.to_owned());
            }
        }
    }
    cli.files.extend(positionals.map(str::to_owned));
    Ok(cli)
}

impl Cli {
    fn apply_option(&mut self, id: OptionId, name: &str, text: Option<String>) -> Result<(), ParseError> {
        let flag = |value: &Option<String>| parse_bool(name, value.as_deref().unwrap_or(""));
        match id {
            OptionId::Help => self.help = flag(&text)?,
            OptionId::Version => self.version = flag(&text)?,
            OptionId::BuildInfo => self.build_info = flag(&text)?,
            OptionId::Quiet => {
                self.quiet = flag(&text)?;
                self.quiet_explicit = true;
            }
            OptionId::Verbose => self.verbose = flag(&text)?,
            // mongosh accepts --locale without changing the JS runtime locale.
            OptionId::Locale => (),
            OptionId::Ipv6 => {
                flag(&text)?;
            }
            OptionId::JsContext => {
                if !matches!(text.as_deref(), Some("repl" | "plain-vm" | "auto")) {
                    return Err(ParseError::Invalid("--jsContext can only have the values repl, plain-vm, auto"));
                }
            }
            OptionId::GssapiHostName => {
                return Err(ParseError::Invalid("Argument --gssapiHostName is not supported in mongosh"))
            }
            OptionId::SkipStartupWarnings => self.skip_startup_warnings = flag(&text)?,
            OptionId::Shell => self.shell = flag(&text)?,
            OptionId::Nodb => self.nodb = flag(&text)?,
            OptionId::Norc => self.norc = flag(&text)?,
            OptionId::Eval => self.evals.push(text.unwrap_or_default()),
            OptionId::File => self.files.push(text.unwrap_or_default()),
            OptionId::Host => self.host = text,
            OptionId::Port => self.port = text,
            OptionId::Username => self.username = text,
            OptionId::Password => match text {
                Some(p) => self.password = Some(p),
                None => self.password_prompt = true,
            },
            OptionId::AuthenticationDatabase => self.auth_db = text,
            OptionId::AuthenticationMechanism => self.auth_mechanism = text,
            OptionId::AwsIamSessionToken => self.aws_session_token = text,
            OptionId::GssapiServiceName => self.gssapi_service_name = text,
            OptionId::SspiHostnameCanonicalization => self.sspi_hostname_canonicalization = text,
            OptionId::SspiRealmOverride => self.sspi_realm_override = text,
            OptionId::AwsAccessKeyId => self.aws_kms.extend(text.map(|value| ("accessKeyId", value))),
            OptionId::AwsSecretAccessKey => self.aws_kms.extend(text.map(|value| ("secretAccessKey", value))),
            OptionId::AwsSessionToken => self.aws_kms.extend(text.map(|value| ("sessionToken", value))),
            OptionId::KmsURL => self.kms_url = text,
            OptionId::KeyVaultNamespace => self.key_vault_namespace = text,
            OptionId::CryptSharedLibPath => self.crypt_shared_path = text,
            OptionId::Tls => self.tls = flag(&text)?,
            OptionId::TlsCertificateKeyFile => self.tls_cert_key_file = text,
            OptionId::TlsCertificateKeyFilePassword => self.tls_cert_key_password = text,
            OptionId::TlsCAFile => self.tls_ca_file = text,
            OptionId::TlsAllowInvalidHostnames => self.tls_allow_invalid_hostnames = flag(&text)?,
            OptionId::TlsAllowInvalidCertificates => self.tls_allow_invalid_certificates = flag(&text)?,
            OptionId::TlsCertificateSelector => self.tls_certificate_selector = text,
            OptionId::TlsCRLFile => self.tls_crl_file = text,
            OptionId::TlsDisabledProtocols => self.tls_disabled_protocols = text,
            OptionId::TlsFIPSMode => self.tls_fips_mode = flag(&text)?,
            OptionId::ApiVersion => self.api_version = text.filter(|version| !version.is_empty()),
            OptionId::ApiStrict => self.api_strict = Some(flag(&text)?),
            OptionId::ApiDeprecationErrors => self.api_deprecation_errors = Some(flag(&text)?),
            OptionId::Json => {
                self.json = match text.as_deref().unwrap_or("canonical") {
                    "false" => None,
                    "" | "true" | "canonical" => Some(JsonMode::Canonical),
                    "relaxed" => Some(JsonMode::Relaxed),
                    _ => return Err(ParseError::Invalid("--json can only have the values relaxed, canonical")),
                };
            }
            OptionId::RetryWrites => self.retry_writes = Some(text.as_deref().is_none_or(|value| value == "true")),
            OptionId::DeepInspect => self.deep_inspect = Some(flag(&text)?),
            OptionId::Browser
            | OptionId::OidcFlows
            | OptionId::OidcRedirectUri
            | OptionId::OidcTrustedEndpoint
            | OptionId::OidcIdTokenAsAccessToken
            | OptionId::OidcNoNonce
            | OptionId::OidcDumpTokens => self.apply_oidc_option(id, name, text)?,
        }
        Ok(())
    }

    fn apply_oidc_option(&mut self, id: OptionId, name: &str, text: Option<String>) -> Result<(), ParseError> {
        let flag = |value: &Option<String>| parse_bool(name, value.as_deref().unwrap_or(""));
        let options = &mut self.oidc;
        match id {
            OptionId::Browser => {
                self.browser_missing = text.as_deref().is_none_or(str::is_empty);
                options.browser = text.map(|command| match command.as_str() {
                    "false" => Browser::Disabled,
                    _ => Browser::Command(command),
                });
            }
            OptionId::OidcFlows => {
                let flows = text.unwrap_or_default();
                options.flows = (!flows.is_empty()).then(|| flows.split(',').map(str::to_owned).collect());
            }
            OptionId::OidcRedirectUri => options.redirect_uri = text,
            OptionId::OidcTrustedEndpoint => options.trust_endpoint = flag(&text)?,
            OptionId::OidcIdTokenAsAccessToken => options.id_token_as_access_token = flag(&text)?,
            OptionId::OidcNoNonce => options.skip_nonce = flag(&text)?,
            OptionId::OidcDumpTokens => {
                options.dump = match text.as_deref().unwrap_or("redacted") {
                    "false" => None,
                    "" | "true" | "redacted" => Some(oidc::Dump::Redacted),
                    "include-secrets" => Some(oidc::Dump::IncludeSecrets),
                    _ => {
                        return Err(ParseError::Invalid(
                            "--oidcDumpTokens can only have the values redacted, include-secrets",
                        ))
                    }
                };
            }
            _ => unreachable!("only called for the options above"),
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JsonMode {
    Canonical,
    Relaxed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LaunchMode {
    Batch,
    Interactive,
}

impl Cli {
    pub(crate) fn launch_mode(&self) -> LaunchMode {
        if self.shell || (self.evals.is_empty() && self.files.is_empty()) {
            LaunchMode::Interactive
        } else {
            LaunchMode::Batch
        }
    }

    pub(crate) fn server_api(&self) -> Option<ServerApi> {
        self.api_version.as_deref().map(|version| ServerApi {
            version: version.to_owned(),
            strict: self.api_strict.unwrap_or(false),
            deprecation_errors: self.api_deprecation_errors.unwrap_or(false),
        })
    }

    /// The options for client-side field level encryption, if there are any.
    pub(crate) fn encryption(&self) -> Result<Option<EncryptionOptions>, String> {
        if self.aws_kms.is_empty() && self.key_vault_namespace.is_none() {
            return Ok(None);
        }
        crate::encryption::available().map_err(|message| format!("Error: {message}"))?;
        let mut kms_providers = Vec::new();
        if !self.aws_kms.is_empty() {
            let credentials = self.aws_kms.iter().map(|(name, value)| ((*name).to_owned(), value.into())).collect();
            let tls = crate::tls::driver_options(&crate::tls::Settings::default());
            let tls = tls.map_err(|message| format!("Error: {message}"))?;
            kms_providers.push((KmsProvider::aws(), credentials, Some(tls)));
        }
        Ok(Some(EncryptionOptions {
            key_vault_namespace: self.key_vault_namespace.clone(),
            kms_providers,
            aws_endpoint: self.kms_url.as_deref().filter(|url| !url.is_empty()).map(endpoint),
            crypt_shared_path: self.crypt_shared_path.clone(),
            ..EncryptionOptions::default()
        }))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.browser_missing {
            return Err("MongoshUnimplementedError: [COMMON-10001] --browser can only be true or a string".into());
        }
        if self.json.is_some() && (self.evals.is_empty() || self.shell || !self.files.is_empty()) {
            return Err(
                "MongoshRuntimeError: Cannot use --json without --eval or with --shell or with extra files".into()
            );
        }
        if self.nodb {
            let given = |options: &[&Option<String>]| {
                options.iter().any(|value| value.as_ref().is_some_and(|text| !text.is_empty()))
            };
            let connection = [
                &self.username,
                &self.password,
                &self.auth_db,
                &self.auth_mechanism,
                &self.aws_session_token,
                &self.gssapi_service_name,
            ];
            if self.retry_writes.is_some() || given(&connection) {
                return Err("MongoParseError: Invalid connection string".into());
            }
            // mongosh handles these later than the others.
            if given(&[&self.sspi_hostname_canonicalization, &self.sspi_realm_override]) {
                return Err("MongoParseError: Invalid connection string \"\"".into());
            }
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

/// The host and port of an address, which is what a master key names.
fn endpoint(url: &str) -> String {
    let address = url.split_once("://").map_or(url, |(_, address)| address);
    address.split('/').next().unwrap_or_default().to_owned()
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
        parse(&args.iter().map(ToString::to_string).collect::<Vec<_>>()).unwrap()
    }

    fn uri(args: &[&str]) -> String {
        let mut conn = build_conn_string(&cli(args)).unwrap();
        conn.remove("appName");
        conn.to_uri()
    }

    #[test]
    fn kms_address_becomes_an_endpoint() {
        assert_eq!(endpoint("https://kms.example.com:8443/path"), "kms.example.com:8443");
        assert_eq!(endpoint("kms.example.com"), "kms.example.com");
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
