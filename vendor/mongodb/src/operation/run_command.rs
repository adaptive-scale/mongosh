use std::convert::TryInto;

use crate::{
    bson::{Document, RawBsonRef, RawDocumentBuf},
    bson_compat::{cstr, CStr},
    client::SESSIONS_UNSUPPORTED_COMMANDS,
    cmap::{conn::PinnedConnectionHandle, Command, RawCommandResponse, StreamDescription},
    error::{Error, ErrorKind, Result, WriteConcernError, WriteFailure, RETRYABLE_READ_CODES, RETRYABLE_WRITE_ERROR},
    operation::{Base, OperationImpl, Retryability},
    options::ClientOptions,
    selection_criteria::SelectionCriteria,
    Database,
};

use super::{BaseOperation, ExecutionContext};

#[derive(Debug, Clone)]
pub(crate) struct RunCommand<'conn> {
    db: Database,
    command: RawDocumentBuf,
    selection_criteria: Option<SelectionCriteria>,
    pinned_connection: Option<&'conn PinnedConnectionHandle>,
    retryable_write: bool,
    retryable_read: bool,
    force_session_support: bool,
}

impl<'conn> RunCommand<'conn> {
    pub(crate) fn new(
        db: Database,
        command: RawDocumentBuf,
        selection_criteria: Option<SelectionCriteria>,
        pinned_connection: Option<&'conn PinnedConnectionHandle>,
    ) -> Self {
        Self {
            db,
            command,
            selection_criteria,
            pinned_connection,
            retryable_write: false,
            retryable_read: false,
            force_session_support: false,
        }
    }

    pub(crate) fn with_retryable_write(mut self, enabled: bool) -> Self {
        self.retryable_write = enabled;
        self
    }

    pub(crate) fn with_retryable_read(mut self, enabled: bool) -> Self {
        self.retryable_read = enabled;
        self
    }

    pub(crate) fn with_cursor_session(mut self, enabled: bool) -> Self {
        self.force_session_support = enabled;
        self
    }

    fn command_name(&self) -> Option<&CStr> {
        self.command
            .into_iter()
            .next()
            .and_then(|r| r.ok())
            .map(|(k, _)| k)
    }
}

impl BaseOperation for RunCommand<'_> {
    type O = Document;

    // Since we can't actually specify a string statically here, we just put a descriptive string
    // that should fail loudly if accidentally passed to the server.
    const NAME: &'static CStr = cstr!("$genericRunCommand");

    fn build(&mut self, description: &StreamDescription) -> Result<Command> {
        if !self.command.is_empty() && self.command_name().is_none() {
            return Err(Error::invalid_argument("invalid BSON document passed to a run_command operation"));
        }
        self.retryable_write &= description.supports_retryable_writes();
        Ok(Command::from_operation(self, self.command.clone()))
    }

    fn extract_at_cluster_time(
        &self,
        response: &crate::bson::RawDocument,
    ) -> Result<Option<crate::bson::Timestamp>> {
        if let Some(RawBsonRef::Timestamp(ts)) = response.get("atClusterTime")? {
            Ok(Some(ts))
        } else {
            super::cursor_get_at_cluster_time(response)
        }
    }

    fn handle_response<'a>(
        &'a self,
        response: &'a RawCommandResponse,
        _context: ExecutionContext<'a>,
    ) -> Result<Self::O> {
        // mongo-sh patch: let the executor retry a write whose concern failed
        // with a retryable error. Other replies keep the error for the shell.
        if self.retryable_write {
            if let Ok(concern) = response.raw_body().get_document("writeConcernError") {
                let concern: WriteConcernError =
                    crate::bson_compat::deserialize_from_slice(concern.as_bytes())?;
                let labels: Option<Vec<String>> = response.raw_body().get_array("errorLabels").ok().map(|labels| {
                    labels
                        .into_iter()
                        .filter_map(|label| Some(label.ok()?.as_str()?.to_owned()))
                        .collect()
                });
                return Err(Error::new(ErrorKind::Write(WriteFailure::WriteConcernError(concern)), labels));
            }
        }
        Ok(response.raw_body().try_into()?)
    }

    fn selection_criteria(&self) -> super::Feature<&SelectionCriteria> {
        // Per spec, runCommand MUST ignore any default read preference from client, database or
        // collection configuration
        match &self.selection_criteria {
            Some(s) => super::Feature::Set(s),
            None => super::Feature::NotSupported,
        }
    }

    fn is_after_cluster_time_write(&self) -> bool {
        // mongo-sh patch: the raw commands that take a causal read concern,
        // as in the Node driver.
        self.command_name()
            .is_some_and(|name| [cstr!("aggregate"), cstr!("count"), cstr!("distinct"), cstr!("find")].contains(&name))
    }

    fn supports_sessions(&self) -> bool {
        self.force_session_support || self.command_name()
            .map(|command_name| {
                !SESSIONS_UNSUPPORTED_COMMANDS.contains(command_name.to_lowercase().as_str())
            })
            .unwrap_or_else(|| self.command.is_empty())
    }

    fn retryability(&self, options: &ClientOptions) -> Retryability {
        if self.retryable_write {
            Retryability::Write
        } else if self.retryable_read && options.retry_reads != Some(false) {
            Retryability::Read
        } else {
            Retryability::None
        }
    }

    fn handle_error(&self, mut error: Error) -> Result<Self::O> {
        // mongo-sh patch: the Node driver labels eligible command failures
        // by their code even when a server omits the label.
        if self.retryable_write
            && error.sdam_code().is_some_and(|code| RETRYABLE_READ_CODES.contains(&code))
        {
            error.add_label(RETRYABLE_WRITE_ERROR);
        }
        Err(error)
    }

    fn is_backpressure_retryable(&self, options: &ClientOptions) -> bool {
        if self.retryable_read {
            options.retry_reads != Some(false)
        } else {
            options.retry_reads != Some(false) && options.retry_writes != Some(false)
        }
    }

    fn pinned_connection(&self) -> Option<&PinnedConnectionHandle> {
        self.pinned_connection
    }

    fn target(&self) -> super::OperationTarget {
        (&self.db).into()
    }

    fn name(&self) -> &CStr {
        self.command_name().unwrap_or(Self::NAME)
    }

    #[cfg(feature = "opentelemetry")]
    type Otel = crate::otel::Witness<Self>;
}

impl OperationImpl for RunCommand<'_> {
    type Kind = Base;
}

#[cfg(feature = "opentelemetry")]
impl crate::otel::OtelInfoDefaults for RunCommand<'_> {}
