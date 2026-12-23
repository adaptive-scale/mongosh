//! The options that a process is started with.

use crate::{cli::JsonMode, native::EncryptionOptions, oidc};

#[derive(Default)]
pub(crate) struct StartupOptions {
    pub interactive: bool,
    pub colors: bool,
    pub tty: bool,
    pub json: Option<JsonMode>,
    pub deep_inspect: Option<bool>,
    pub skip_startup_warnings: bool,
    pub server_api: Option<ServerApi>,
    /// The options for client-side field level encryption on the command line.
    pub encryption: Option<EncryptionOptions>,
    pub crypt_shared_path: Option<String>,
    /// The options for signing in on the command line.
    pub oidc: oidc::Options,
}

pub(crate) struct ServerApi {
    pub version: String,
    pub strict: bool,
    pub deprecation_errors: bool,
}

impl StartupOptions {
    /// Whether server documents print without the usual limits.
    pub(crate) fn deep_inspect(&self) -> bool {
        self.deep_inspect.unwrap_or(self.interactive)
    }

    /// Whether a script prints whole batches.
    pub(crate) fn inspect_batch_fully(&self) -> bool {
        !self.interactive && self.deep_inspect.unwrap_or(true)
    }
}
