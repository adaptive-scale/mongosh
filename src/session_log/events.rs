//! The events that the shell logs, with the numbers and messages of mongosh.

/// The events that the shell itself logs, with the numbers mongosh gives them.
#[derive(Clone, Copy)]
pub(crate) enum Event {
    Start = 0,
    StartRepl = 2,
    Connect = 4,
    Error = 6,
    Evaluate = 7,
    ApiCall = 11,
    LoadFile = 12,
    LoadStartupFile = 14,
    Custom = 54,
}

impl Event {
    pub(super) fn id(self) -> u32 {
        1_000_000_000 + self as u32
    }

    pub(super) fn context_and_message(self) -> (&'static str, &'static str) {
        match self {
            Self::Start => ("log", "Starting log"),
            Self::StartRepl => ("repl", "Started REPL"),
            Self::Connect => ("connect", "Connecting to server"),
            Self::Evaluate => ("repl", "Evaluating input"),
            Self::ApiCall => ("shell-api", "Performed API call"),
            Self::LoadFile => ("shell-api", "Loading file via load()"),
            Self::LoadStartupFile => ("repl", "Loading .mongoshrc.js"),
            // The caller supplies the message.
            Self::Error => ("startup", ""),
            Self::Custom => ("custom-log", ""),
        }
    }
}

/// What happens while the user signs in, with the numbers of mongosh's OIDC plugin.
#[derive(Clone, Copy)]
pub(crate) enum OidcEvent {
    CallbackAccepted = 2,
    CallbackRejected = 3,
    Listening = 7,
    OpenBrowser = 9,
    NotifyDeviceFlow = 10,
    AttemptStarted = 11,
    AttemptFailed = 12,
    RefreshFailed = 14,
    Failed = 16,
    Succeeded = 17,
    Refreshed = 19,
}

impl OidcEvent {
    pub(super) fn id(self) -> u32 {
        1_002_000_000 + self as u32
    }

    pub(super) fn severity_and_message(self) -> (&'static str, &'static str) {
        match self {
            Self::CallbackAccepted => ("I", "OIDC callback accepted"),
            Self::CallbackRejected => ("W", "OIDC callback rejected"),
            Self::Listening => ("I", "Successfully listening on local server"),
            Self::OpenBrowser => ("I", "Opening browser"),
            Self::NotifyDeviceFlow => ("I", "Notifying user about device flow authentication"),
            Self::AttemptStarted => ("I", "Authentication attempt started"),
            Self::AttemptFailed => ("W", "Authentication attempt failed"),
            Self::RefreshFailed => ("W", "Token refresh failed"),
            Self::Failed => ("W", "Authentication failed"),
            Self::Succeeded => ("I", "Authentication succeeded"),
            Self::Refreshed => ("I", "Token refresh attempt succeeded"),
        }
    }
}
