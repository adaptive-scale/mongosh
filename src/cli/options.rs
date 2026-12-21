//! Recognized CLI spellings and token consumption rules.

use super::Kind;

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
    pub fn diagnostic_name<'a>(&self, spelling: &'a str) -> &'a str {
        if self.alias == Some(spelling) {
            spelling
        } else {
            self.name
        }
    }
}

pub(super) fn lookup(name: &str, single_dash: bool) -> Option<&'static OptionSpec> {
    OPTIONS.iter().find(|spec| {
        spec.name == name
            || spec.alias == Some(name)
            || spec.deprecated == Some(name)
            || (single_dash && spec.short == Some(name))
    })
}

options! {
    Help: "help", Flag, None, Some("h"), None;
    Version: "version", Flag, None, None, None;
    BuildInfo: "build-info", Flag, Some("buildInfo"), None, None;
    Quiet: "quiet", Flag, None, None, None;
    Verbose: "verbose", Flag, None, None, None;
    Browser: "browser", OptionalNext, None, None, None;
    Locale: "locale", Value, None, None, None;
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
