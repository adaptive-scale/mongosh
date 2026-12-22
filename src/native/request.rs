//! Commands as the driver runs them.

use std::time::Duration;

use mongodb::bson::{RawBsonRef, RawDocument};
use rquickjs::Value;

use super::{ClientId, SessionId};
use crate::convert::Decoding;

#[derive(Clone, Copy, Default)]
pub(crate) enum Operation {
    #[default]
    Raw,
    Read,
    ListDatabases,
    CollectionWrite,
    CursorRead,
    WriteAggregation,
    ChangeStream,
    CommandCursor,
    ClientBulkWrite,
}

impl Operation {
    pub(crate) fn uses_read_preference(self) -> bool {
        matches!(self, Self::Read | Self::ListDatabases | Self::CursorRead | Self::ChangeStream)
    }

    pub(crate) fn uses_read_concern(self) -> bool {
        matches!(self, Self::Read | Self::CursorRead | Self::WriteAggregation)
    }

    pub(crate) fn retries_read(self, command: &RawDocument) -> bool {
        match self {
            Self::Read | Self::ListDatabases | Self::CursorRead | Self::ChangeStream => true,
            Self::CommandCursor => matches!(command_name(command), Some("listCollections" | "listIndexes")),
            Self::Raw | Self::CollectionWrite | Self::WriteAggregation | Self::ClientBulkWrite => false,
        }
    }

    pub(crate) fn retries_write(self, command: &RawDocument) -> bool {
        if !matches!(self, Self::CollectionWrite)
            || matches!(
                command.get_document("writeConcern").ok().and_then(|concern| concern.get("w").ok().flatten()),
                Some(RawBsonRef::Int32(0) | RawBsonRef::Int64(0) | RawBsonRef::Double(0.0))
            )
        {
            return false;
        }
        match command_name(command) {
            Some("insert" | "findAndModify") => true,
            Some("update") => command.get_array("updates").is_ok_and(|updates| {
                updates.into_iter().all(|update| {
                    update
                        .ok()
                        .and_then(|value| value.as_document())
                        .is_some_and(|doc| doc.get_bool("multi").ok() != Some(true))
                })
            }),
            Some("delete") => command.get_array("deletes").is_ok_and(|deletes| {
                deletes.into_iter().all(|delete| {
                    delete
                        .ok()
                        .and_then(|value| value.as_document())
                        .is_some_and(|doc| doc.get_i32("limit").ok() == Some(1))
                })
            }),
            _ => false,
        }
    }
}

fn command_name(command: &RawDocument) -> Option<&str> {
    command.iter().next().and_then(|entry| entry.ok()).map(|(name, _)| name)
}

/// How an operation runs and how its reply is decoded.
#[derive(Clone, Copy, Default)]
pub(crate) struct Execution {
    pub decoding: Decoding,
    pub timeout: Option<Duration>,
}

pub(crate) enum Selection<'js> {
    DriverDefault,
    Primary,
    Explicit(Value<'js>),
}

/// A single driver invocation. Keep the JavaScript document until encoding so
/// command key order and BSON conversion hooks survive the shell boundary.
pub(crate) struct Request<'js> {
    pub client: ClientId,
    pub database: String,
    pub document: Value<'js>,
    pub operation: Operation,
    pub session: Option<SessionId>,
    pub selection: Selection<'js>,
    pub execution: Execution,
}
