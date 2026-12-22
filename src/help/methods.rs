//! Completion results for documented shell methods, indexed by function identity.

use rquickjs::{Function, Object, Result};

use super::HelpState;
use crate::{classes::ShellClass, js::properties::passive_property};

#[derive(Clone, Copy)]
pub(super) enum ReturnKind {
    Class(ShellClass),
    /// The type of the cursor that the method was called on.
    Receiver,
}

impl ReturnKind {
    fn for_method(receiver: &str, name: &str) -> Option<Self> {
        use ShellClass::*;
        let class = match (receiver, name) {
            ("Collection", "find") => Cursor,
            ("Database" | "Collection", "aggregate") => AggregationCursor,
            ("Collection", "explain") => Explainable,
            ("Mongo" | "Database" | "Collection", "watch") => ChangeStreamCursor,
            ("Database", "getSiblingDB") | ("Mongo" | "Collection", "getDB") | ("Session", "getDatabase") => Database,
            ("Mongo" | "Database", "getCollection") => Collection,
            ("Database" | "Collection" | "Session", "getMongo") => Mongo,
            ("Mongo", "startSession") => Session,
            ("Collection", "initializeOrderedBulkOp" | "initializeUnorderedBulkOp") => Bulk,
            ("Collection", "getPlanCache") => PlanCache,
            ("Cursor" | "AggregationCursor" | "RunCommandCursor", name) if CURSOR_CHAIN.contains(&name) => {
                return Some(Self::Receiver)
            }
            _ => return None,
        };
        Some(Self::Class(class))
    }
}

pub(super) fn record(receiver: &str, name: &str, function: &Function<'_>) {
    if let Some(kind) = ReturnKind::for_method(receiver, name) {
        let state = crate::js::state::<HelpState>(function.ctx());
        state.results.borrow_mut().insert(function.clone().into_value(), kind);
    }
}

pub(crate) fn completion_result<'js>(receiver: &Object<'js>, name: &str) -> Result<Option<Object<'js>>> {
    let ctx = receiver.ctx();
    let method = passive_property(receiver.clone(), name)?.and_then(|property| property.value.into_function());
    let Some(method) = method else { return Ok(None) };
    let kind = crate::js::state::<HelpState>(ctx).results.borrow().get(method.as_value()).copied();
    let class = match kind {
        Some(ReturnKind::Class(class)) => Some(class),
        Some(ReturnKind::Receiver) => {
            let kind: Option<String> = super::shell_type(receiver.as_value())?.get()?;
            kind.as_deref().and_then(ShellClass::from_name)
        }
        None => None,
    };
    class.map(|class| class.prototype(ctx)).transpose()
}

const CURSOR_CHAIN: &[&str] = &[
    "sort",
    "limit",
    "skip",
    "projection",
    "hint",
    "batchSize",
    "collation",
    "comment",
    "maxTimeMS",
    "min",
    "max",
    "readPref",
    "readConcern",
    "returnKey",
    "showRecordId",
    "allowDiskUse",
    "allowPartialResults",
    "noCursorTimeout",
    "tailable",
    "pretty",
    "map",
    "addOption",
    "maxAwaitTimeMS",
    "oplogReplay",
];
