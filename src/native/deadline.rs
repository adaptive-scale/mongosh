//! Client-side operation timeouts, requested with the `timeoutMS` option.

use std::{
    future::Future,
    time::{Duration, Instant},
};

use mongodb::{
    bson::{RawDocument, RawDocumentBuf},
    error::{Error as MongoError, ErrorKind},
};

const MAX_TIME_EXPIRED: i32 = 50;

/// The reason an operation ran out of time.
pub(crate) enum TimeoutError {
    Client(Duration),
    Server(MongoError),
}

#[derive(Clone, Copy)]
pub(super) struct Deadline {
    timeout: Duration,
    expires: Instant,
}

impl Deadline {
    pub(super) fn after(timeout: Duration) -> Self {
        Self { timeout, expires: Instant::now() + timeout }
    }

    pub(super) fn renewed(self) -> Self {
        Self::after(self.timeout)
    }

    /// Ask the server to give up as well, so that it does not finish the work alone.
    pub(super) fn limit_command(self, command: &RawDocument) -> Result<RawDocumentBuf, MongoError> {
        let mut limited = RawDocumentBuf::new();
        for field in command {
            let (key, value) = field?;
            if key != "maxTimeMS" {
                limited.append_ref(key, value);
            }
        }
        limited.append("maxTimeMS", i32::try_from(self.timeout.as_millis()).unwrap_or(i32::MAX).max(1));
        Ok(limited)
    }
}

/// Run a driver operation until its deadline, if it has one.
pub(super) async fn run_until<T>(
    deadline: Option<Deadline>,
    operation: impl Future<Output = Result<T, MongoError>>,
) -> Result<T, MongoError> {
    let Some(deadline) = deadline else { return operation.await };
    match tokio::time::timeout_at(deadline.expires.into(), operation).await {
        Err(_) => Err(MongoError::custom(TimeoutError::Client(deadline.timeout))),
        Ok(Err(error)) if server_timed_out(&error) => Err(MongoError::custom(TimeoutError::Server(error))),
        Ok(result) => result,
    }
}

fn server_timed_out(error: &MongoError) -> bool {
    matches!(error.kind.as_ref(), ErrorKind::Command(command) if command.code == MAX_TIME_EXPIRED)
}
