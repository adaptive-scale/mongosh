//! Command-line options and positional arguments, following mongosh's rules (`mongosh [options] [db address] [file names]`).

use crate::{
    oidc::{self, Browser, Dump},
    settings::ServerApi,
};

mod connection;
mod encryption;
mod options;
mod validation;

pub(crate) use connection::build_conn_string;
use options::{Kind, OptionId, OptionToken};

pub(crate) const USAGE: &str = include_str!("cli/usage.txt");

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

/// Read an option that is off or has one of these modes. The first is the default. None if the value is unknown.
fn parse_mode<T: Copy, const N: usize>(value: Option<&str>, modes: [(&str, T); N]) -> Option<Option<T>> {
    match value {
        Some("false") => Some(None),
        None | Some("" | "true") => Some(Some(modes[0].1)),
        Some(value) => modes.iter().find(|(name, _)| *name == value).map(|(_, mode)| Some(*mode)),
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
    #[expect(clippy::too_many_lines, reason = "one entry for each option")]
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
                let modes = [("canonical", JsonMode::Canonical), ("relaxed", JsonMode::Relaxed)];
                let invalid = "--json can only have the values relaxed, canonical";
                self.json = parse_mode(text.as_deref(), modes).ok_or(ParseError::Invalid(invalid))?;
            }
            OptionId::RetryWrites => self.retry_writes = Some(text.as_deref().is_none_or(|value| value == "true")),
            OptionId::DeepInspect => self.deep_inspect = Some(flag(&text)?),
            OptionId::Browser => {
                self.browser_missing = text.as_deref().is_none_or(str::is_empty);
                self.oidc.browser = text.map(|command| match command.as_str() {
                    "false" => Browser::Disabled,
                    _ => Browser::Command(command),
                });
            }
            OptionId::OidcFlows => {
                let flows = text.filter(|flows| !flows.is_empty());
                self.oidc.flows = flows.map(|flows| flows.split(',').map(str::to_owned).collect());
            }
            OptionId::OidcRedirectUri => self.oidc.redirect_uri = text,
            OptionId::OidcTrustedEndpoint => self.oidc.trust_endpoint = flag(&text)?,
            OptionId::OidcIdTokenAsAccessToken => self.oidc.id_token_as_access_token = flag(&text)?,
            OptionId::OidcNoNonce => self.oidc.skip_nonce = flag(&text)?,
            OptionId::OidcDumpTokens => {
                let modes = [("redacted", Dump::Redacted), ("include-secrets", Dump::IncludeSecrets)];
                let invalid = "--oidcDumpTokens can only have the values redacted, include-secrets";
                self.oidc.dump = parse_mode(text.as_deref(), modes).ok_or(ParseError::Invalid(invalid))?;
            }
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
}

fn is_connection_specifier(arg: &str) -> bool {
    arg.starts_with("mongodb://")
        || arg.starts_with("mongodb+srv://")
        || !(arg.ends_with(".js") || arg.ends_with(".mongodb"))
}

#[cfg(test)]
mod tests;
