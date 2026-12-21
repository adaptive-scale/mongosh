//! Shared limits and operation bookkeeping for the shell write helpers.

use rquickjs::{Array, Exception, Object, Result, Value};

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

#[derive(Clone, Copy)]
pub(crate) enum UpdateInput {
    Collection,
    ClientBulk,
}

pub(crate) fn has_atomic_operators(update: &Value<'_>, input: UpdateInput) -> Result<bool> {
    if let Some(pipeline) = update.as_array() {
        for stage in pipeline.iter::<Value>() {
            let stage = stage?;
            if crate::js::nullish(&stage) {
                return Err(Exception::throw_type(update.ctx(), "Cannot convert undefined or null to object"));
            }
            if atomic_document(&stage, input)? {
                return Ok(true);
            }
        }
        Ok(false)
    } else {
        atomic_document(update, input)
    }
}

fn atomic_document(update: &Value<'_>, input: UpdateInput) -> Result<bool> {
    let first = match input {
        UpdateInput::Collection => {
            let Some(document) = update.as_object().filter(|_| !update.is_function()) else { return Ok(false) };
            document.keys::<String>().next().transpose()?
        }
        UpdateInput::ClientBulk => {
            let ctx = update.ctx();
            if crate::js::nullish(update) {
                return Err(Exception::throw_type(ctx, "Cannot convert undefined or null to object"));
            }
            let keys: Array = crate::js::call(&ctx.globals().get("Object")?, "keys", (update.clone(),))?;
            keys.get::<Option<String>>(0)?
        }
    };
    Ok(first.is_some_and(|key| key.starts_with('$')))
}
