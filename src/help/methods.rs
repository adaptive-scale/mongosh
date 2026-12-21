//! Completion results for documented shell methods, indexed by function identity.

use std::collections::HashSet;

use rquickjs::{function::This, Function, Object, Result, Value};

use crate::{engine::msh, js::call};

#[derive(Clone, Copy)]
enum ReturnKind {
    Cursor,
    Receiver,
    AggregationCursor,
    Explainable,
    ChangeStreamCursor,
    Database,
    Collection,
    Mongo,
    Session,
    Bulk,
    PlanCache,
}

impl ReturnKind {
    fn class(self) -> &'static str {
        match self {
            Self::Cursor => "Cursor",
            Self::Receiver => "$receiver",
            Self::AggregationCursor => "AggregationCursor",
            Self::Explainable => "Explainable",
            Self::ChangeStreamCursor => "ChangeStreamCursor",
            Self::Database => "Database",
            Self::Collection => "Collection",
            Self::Mongo => "Mongo",
            Self::Session => "Session",
            Self::Bulk => "Bulk",
            Self::PlanCache => "PlanCache",
        }
    }

    fn for_method(receiver: &str, name: &str) -> Option<Self> {
        use ReturnKind::*;
        Some(match (receiver, name) {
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
            ("Cursor" | "AggregationCursor" | "RunCommandCursor", name) if CURSOR_CHAIN.contains(&name) => Receiver,
            _ => return None,
        })
    }
}

pub(super) fn record(receiver: &str, name: &str, function: &Function<'_>) -> Result<()> {
    if let Some(kind) = ReturnKind::for_method(receiver, name) {
        let map: Object = msh(function.ctx()).get("methodResults")?;
        call::<()>(&map, "set", (function.clone(), kind.class()))?;
    }
    Ok(())
}

pub(crate) fn completion_result<'js>(receiver: &Object<'js>, name: &str) -> Result<Option<Object<'js>>> {
    let ctx = receiver.ctx();
    let object: Object = ctx.globals().get("Object")?;
    let mut current = receiver.clone();
    let mut seen = HashSet::new();
    while seen.insert(current.clone()) {
        if let Some(descriptor) = call::<Option<Object>>(&object, "getOwnPropertyDescriptor", (current.clone(), name))?
        {
            let value: Value = descriptor.get("value")?;
            let Some(function) = value.into_function() else { return Ok(None) };
            let internals = msh(ctx);
            let map: Object = internals.get("methodResults")?;
            let get: Function = map.get("get")?;
            let class: Option<String> = get.call((This(map), function))?;
            let class = match class.as_deref() {
                Some("$receiver") => super::shell_type(receiver.as_value())?.get::<Option<String>>()?,
                _ => class,
            };
            return match class {
                Some(class) => internals.get::<_, Object>(class)?.get("prototype"),
                None => Ok(None),
            };
        }
        let Some(parent) = call::<Option<Object>>(&object, "getPrototypeOf", (current,))? else {
            return Ok(None);
        };
        current = parent;
    }
    Ok(None)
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
