//! Shared limits and operation bookkeeping for the shell write helpers.

use rquickjs::{Object, Result, Value};

pub(crate) const MAX_BSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_BATCH_OPERATIONS: usize = 100_000;

pub(crate) fn fits(operations: usize, bytes: usize, next_bytes: usize, limit: usize) -> bool {
    operations < MAX_BATCH_OPERATIONS && next_bytes <= limit.saturating_sub(bytes) && bytes <= limit
}

pub(crate) fn assign_id(document: &Object<'_>, replace_null: bool) -> Result<()> {
    let id: Value = document.get("_id")?;
    if id.is_undefined() || replace_null && id.is_null() {
        let id: Value = crate::bson_bindings::constructor(document.ctx(), "ObjectId")?.construct(())?;
        document.set("_id", id)?;
    }
    Ok(())
}
