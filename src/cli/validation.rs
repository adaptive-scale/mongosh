//! Combinations of options that mongosh rejects.

use super::Cli;

impl Cli {
    /// Check the options against each other. mongosh reports the first problem in this order.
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
            self.validate_without_connection()?;
        }
        self.validate_server_api()
    }

    /// Options for a connection make mongosh parse an address, which is empty with `--nodb`.
    fn validate_without_connection(&self) -> Result<(), String> {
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
        Ok(())
    }

    fn validate_server_api(&self) -> Result<(), String> {
        match self.api_version.as_deref() {
            None if self.api_strict.is_some() || self.api_deprecation_errors.is_some() => {
                Err("MongoParseError: Invalid `serverApi` property; must specify a version from the following enum: [\"1\"]".into())
            }
            None | Some("1") => Ok(()),
            Some(version) => Err(format!(
                "MongoParseError: Invalid server API version={version}; must be in the following enum: [\"1\"]"
            )),
        }
    }
}
