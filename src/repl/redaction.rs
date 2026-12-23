//! Decide what the REPL history keeps of commands that hold private data.

use std::{borrow::Cow, sync::LazyLock};

use regex::Regex;
use rquickjs::CatchResultExt;

use crate::{engine::Engine, settings::redact_history};

/// The `redactHistory` setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Redaction {
    Keep,
    Remove,
    RemoveRedact,
}

impl Redaction {
    pub(super) fn configured(engine: &Engine) -> Self {
        let setting = engine.context().with(|ctx| redact_history(&ctx).catch(&ctx).ok());
        match setting.as_deref() {
            Some("keep") => Self::Keep,
            Some("remove-redact") => Self::RemoveRedact,
            _ => Self::Remove,
        }
    }

    pub(super) fn allows(self, input: &str) -> bool {
        self == Self::Keep || !is_sensitive(input)
    }

    /// The form to store, or None for a command that must not be stored.
    pub(super) fn apply(self, input: &str) -> Option<Cow<'_, str>> {
        self.allows(input).then(|| if self == Self::RemoveRedact { redact(input) } else { Cow::Borrowed(input) })
    }
}

/// Like mongosh, recognize commands that carry credentials.
pub(crate) fn is_sensitive(input: &str) -> bool {
    static CREDENTIALS: LazyLock<Regex> = LazyLock::new(|| {
        // An unescaped password can hold any delimiter, so look for the @ up to the end of the string.
        Regex::new(concat!(
            r"\b(?:createUser|auth|updateUser|changeUserPassword|connect|Mongo|passwordPrompt)\b",
            r#"|mongodb(?:\+srv)?://[^\s'"]*@"#,
        ))
        .expect("valid credential pattern")
    });
    CREDENTIALS.is_match(input)
}

/// Replace private values with the placeholders mongosh uses, in its order.
pub(crate) fn redact(input: &str) -> Cow<'_, str> {
    const USER_DIRECTORIES: &str = "Users|user|users|usr|u01|home|Documents and Settings|Profiles";
    static RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        [
            (r#"(BinData\((?:0|[1-9][0-9]{0,2})\s*,\s*['"]?)[A-Za-z0-9+/=\s]+(['"]?\))"#.into(), "${1}<base64>${2}"),
            ("(?s)-----BEGIN CERTIFICATE-----.*-----END CERTIFICATE-----".into(), "<certificate>"),
            ("(?s)-----BEGIN RSA PRIVATE KEY-----.*-----END RSA PRIVATE KEY-----".into(), "<private key>"),
            (format!(r"((?:file://|/)(?:{USER_DIRECTORIES}|var/users|export/home)/)[^/]*/"), "${1}<user>/"),
            (format!(r"((?:file://|\\)(?:{USER_DIRECTORIES}|var\\users|export\\home)\\)[^/]*\\"), r"${1}<user>\"),
            (
                concat!(
                    r#"(?im)(^|[ \t\r\n\v\f"'`])[a-z0-9.!#$%&'*+/=?^_`{|}~-]{1,64}"#,
                    r#"@[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?(["'`]?))+"#,
                )
                .into(),
                "${1}<email>${2}",
            ),
            (r"(?i)mongodb(?:\+srv)?://\S+".into(), "<mongodb uri>"),
            (
                r"(?:(?:1?[0-9][0-9]?|2[0-4][0-9]|25[0-5])\.){3}(?:1?[0-9][0-9]?|2[0-4][0-9]|25[0-5])".into(),
                "<ip address>",
            ),
            (
                r"(?i)https?://(?:www\.)?[-a-z0-9@:%._+~#=]{2,256}(?:\.[a-z]{2,6})?\b[-a-z0-9@:%_+.~#?&/=]*".into(),
                "<url>",
            ),
            (r"#schema/\w+\.\w+".into(), "#schema/<namespace>"),
        ]
        .into_iter()
        .map(|(pattern, replacement): (String, _)| {
            (Regex::new(&pattern).expect("valid redaction pattern"), replacement)
        })
        .collect()
    });
    RULES.iter().fold(Cow::Borrowed(input), |text, (pattern, replacement)| {
        match pattern.replace_all(&text, *replacement) {
            Cow::Borrowed(_) => text,
            Cow::Owned(redacted) => Cow::Owned(redacted),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_values_are_replaced_with_placeholders() {
        for (input, expected) in [
            ("find({email:'jane.doe@example.com'})", "find({email:'<email>'})"),
            // An address may start with a quote, so mongosh takes one after a space too.
            ("find({email: 'jane.doe@example.com'})", "find({email: <email>'})"),
            ("db.c.find({ip: '10.20.30.40'})", "db.c.find({ip: '<ip address>'})"),
            ("load('/home/jane/setup.js')", "load('/home/<user>/setup.js')"),
            (r"load('C:\Users\jane\setup.js')", r"load('C:\Users\<user>\setup.js')"),
            ("BinData(0, 'c2VjcmV0')", "BinData(0, '<base64>')"),
            ("fetch('https://example.com/a?b=c')", "fetch('<url>')"),
            ("x = '-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----'", "x = '<certificate>'"),
            ("db.c.find({a: 1})", "db.c.find({a: 1})"),
        ] {
            assert_eq!(Redaction::RemoveRedact.apply(input).as_deref(), Some(expected));
            assert_eq!(Redaction::Remove.apply(input).as_deref(), Some(input));
        }
    }

    #[test]
    fn commands_with_credentials_are_stored_only_when_asked() {
        for input in [
            "db.auth('jane', 'secret')",
            "uri = 'mongodb://jane:secret@host/'",
            "uri = 'mongodb://jane:sec/ret@host/'",
            "uri = 'mongodb+srv://jane:sec?ret@host/'",
        ] {
            assert_eq!(Redaction::Remove.apply(input), None);
            assert_eq!(Redaction::RemoveRedact.apply(input), None);
            assert_eq!(Redaction::Keep.apply(input).as_deref(), Some(input));
        }
        assert!(!is_sensitive("db.authors.find({uri: 'mongodb://host/'})"));
    }
}
