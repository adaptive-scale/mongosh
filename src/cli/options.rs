//! Recognized CLI spellings and token consumption rules.

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Flag,
    /// Takes a value, from `--opt=value` or the next argument.
    Value,
    /// Value is optional and only read from `--opt=value`.
    OptionalValue,
    /// Value is optional; the next argument is used unless it is an option.
    OptionalNext,
}

macro_rules! options {
    ($($id:ident: $name:literal, $kind:ident, $alias:expr, $short:expr, $deprecated:expr;)*) => {
        #[derive(Clone, Copy)]
        pub(super) enum OptionId { $($id),* }

        const OPTIONS: &[OptionSpec] = &[
            $(OptionSpec { id: OptionId::$id, name: $name, kind: Kind::$kind,
                alias: $alias, short: $short, deprecated: $deprecated },)*
        ];
    };
}

pub(super) struct OptionSpec {
    pub id: OptionId,
    name: &'static str,
    pub kind: Kind,
    alias: Option<&'static str>,
    short: Option<&'static str>,
    pub deprecated: Option<&'static str>,
}

impl OptionSpec {
    pub(super) fn diagnostic_name<'a>(&self, spelling: &'a str) -> &'a str {
        if self.alias == Some(spelling) {
            spelling
        } else {
            self.name
        }
    }
}

fn lookup(name: &str, single_dash: bool) -> Option<&'static OptionSpec> {
    OPTIONS.iter().find(|spec| {
        spec.name == name
            || spec.alias == Some(name)
            || spec.deprecated == Some(name)
            || (single_dash && spec.short == Some(name))
    })
}

pub(super) struct OptionToken<'a> {
    pub spec: &'static OptionSpec,
    pub spelling: &'a str,
    pub inline: Option<&'a str>,
}

impl<'a> OptionToken<'a> {
    pub(super) fn parse(argument: &'a str) -> Result<Option<Self>, String> {
        let (body, single_dash) = match argument.strip_prefix("--") {
            Some(body) => (body, false),
            None => match argument.strip_prefix('-') {
                Some(body) if !body.is_empty() => (body, true),
                _ => return Ok(None),
            },
        };
        let (mut spelling, mut inline) = body.split_once('=').map_or((body, None), |(name, value)| (name, Some(value)));
        if !single_dash && inline.is_none() {
            if let Some(name) = spelling.strip_prefix("no-") {
                if lookup(name, false).is_some_and(|spec| {
                    matches!(spec.kind, Kind::Flag | Kind::OptionalValue) || matches!(spec.id, OptionId::Browser)
                }) {
                    spelling = name;
                    inline = Some("false");
                }
            }
        }
        let spec = lookup(spelling, single_dash)
            .ok_or_else(|| format!("Error parsing command line: unrecognized option: {argument}"))?;
        Ok(Some(Self { spec, spelling, inline }))
    }
}

options! {
    Help: "help", Flag, None, Some("h"), None;
    Version: "version", Flag, None, None, None;
    BuildInfo: "build-info", Flag, Some("buildInfo"), None, None;
    Quiet: "quiet", Flag, None, None, None;
    Verbose: "verbose", Flag, None, None, None;
    Browser: "browser", OptionalNext, None, None, None;
    Locale: "locale", Value, None, None, None;
    Ipv6: "ipv6", Flag, None, None, None;
    JsContext: "jsContext", Value, None, None, None;
    GssapiHostName: "gssapiHostName", Value, None, None, None;
    SkipStartupWarnings: "skipStartupWarnings", Flag, None, None, None;
    Shell: "shell", Flag, None, None, None;
    Nodb: "nodb", Flag, None, None, None;
    Norc: "norc", Flag, None, None, None;
    Eval: "eval", Value, None, None, None;
    File: "file", Value, None, Some("f"), None;
    Host: "host", Value, None, None, None;
    Port: "port", Value, None, None, None;
    Username: "username", Value, None, Some("u"), None;
    Password: "password", OptionalNext, None, Some("p"), None;
    AuthenticationDatabase: "authenticationDatabase", Value, None, None, None;
    AuthenticationMechanism: "authenticationMechanism", Value, None, None, None;
    AwsIamSessionToken: "awsIamSessionToken", Value, None, None, None;
    GssapiServiceName: "gssapiServiceName", Value, None, None, None;
    SspiHostnameCanonicalization: "sspiHostnameCanonicalization", Value, None, None, None;
    SspiRealmOverride: "sspiRealmOverride", Value, None, None, None;
    AwsAccessKeyId: "awsAccessKeyId", Value, None, None, None;
    AwsSecretAccessKey: "awsSecretAccessKey", Value, None, None, None;
    AwsSessionToken: "awsSessionToken", Value, None, None, None;
    KmsURL: "kmsURL", Value, None, None, None;
    KeyVaultNamespace: "keyVaultNamespace", Value, None, None, None;
    CryptSharedLibPath: "cryptSharedLibPath", Value, Some("csfleLibraryPath"), None, None;
    OidcFlows: "oidcFlows", Value, None, None, None;
    OidcRedirectUri: "oidcRedirectUri", Value, Some("oidcRedirectUrl"), None, None;
    OidcTrustedEndpoint: "oidcTrustedEndpoint", Flag, None, None, None;
    OidcIdTokenAsAccessToken: "oidcIdTokenAsAccessToken", Flag, Some("oidcIDTokenAsAccessToken"), None, None;
    OidcDumpTokens: "oidcDumpTokens", OptionalValue, None, None, None;
    OidcNoNonce: "oidcNoNonce", Flag, None, None, None;
    Tls: "tls", Flag, None, None, Some("ssl");
    TlsCertificateKeyFile: "tlsCertificateKeyFile", Value, None, None, Some("sslPEMKeyFile");
    TlsCertificateKeyFilePassword: "tlsCertificateKeyFilePassword", Value, None, None, Some("sslPEMKeyPassword");
    TlsCAFile: "tlsCAFile", Value, None, None, Some("sslCAFile");
    TlsAllowInvalidHostnames: "tlsAllowInvalidHostnames", Flag, None, None, Some("sslAllowInvalidHostnames");
    TlsAllowInvalidCertificates: "tlsAllowInvalidCertificates", Flag, None, None, Some("sslAllowInvalidCertificates");
    TlsCertificateSelector: "tlsCertificateSelector", Value, None, None, Some("sslCertificateSelector");
    TlsCRLFile: "tlsCRLFile", Value, None, None, Some("sslCRLFile");
    TlsDisabledProtocols: "tlsDisabledProtocols", Value, None, None, Some("sslDisabledProtocols");
    TlsFIPSMode: "tlsFIPSMode", Flag, None, None, Some("sslFIPSMode");
    ApiVersion: "apiVersion", Value, None, None, None;
    ApiStrict: "apiStrict", Flag, None, None, None;
    ApiDeprecationErrors: "apiDeprecationErrors", Flag, None, None, None;
    Json: "json", OptionalValue, None, None, None;
    RetryWrites: "retryWrites", OptionalValue, None, None, None;
    DeepInspect: "deep-inspect", OptionalValue, Some("deepInspect"), None, None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn published_synopsis_matches_parser() {
        let mut published = BTreeMap::new();
        for line in crate::cli::USAGE.lines().map(str::trim_start) {
            if !line.starts_with('-') {
                continue;
            }
            let synopsis = line.split_once("  ").map_or(line, |(synopsis, _)| synopsis);
            let mut words = synopsis.split_whitespace();
            let first = words.next().unwrap();
            let (short, long) = if first.starts_with("--") {
                (None, first)
            } else {
                (Some(first.trim_start_matches('-').trim_end_matches(',')), words.next().unwrap())
            };
            let long = long.trim_start_matches("--");
            let (name, inline) = long.split_once('[').map_or((long, false), |(name, _)| (name, true));
            let following = words.next() == Some("[arg]");
            published.insert(name, (short, inline, following));
        }
        for option in OPTIONS {
            let help = published.remove(option.name);
            if matches!(
                option.id,
                OptionId::Verbose | OptionId::Locale | OptionId::JsContext | OptionId::GssapiHostName
            ) {
                assert!(help.is_none(), "hidden option --{}", option.name);
                continue;
            }
            let takes_inline = option.kind == Kind::OptionalValue;
            let takes_following = matches!(option.kind, Kind::Value | Kind::OptionalNext);
            assert_eq!(help, Some((option.short, takes_inline, takes_following)), "--{}", option.name);
        }
        assert!(published.is_empty(), "unrecognized options in help: {published:?}");
    }
}
