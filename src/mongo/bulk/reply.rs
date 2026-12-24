//! Client bulk command reply decoding and partial results.

use rquickjs::{Array, Ctx, Error, Object, Result, Value};

use super::{new_map, COUNTS};
use crate::{
    classes::ShellClass,
    errors::{self, ErrorClass},
    js::{call, object},
};

pub(super) struct BulkResult<'js> {
    pub(super) result: Object<'js>,
    write_errors: Object<'js>,
    write_concern_errors: Array<'js>,
    verbose: bool,
}

impl<'js> BulkResult<'js> {
    pub(super) fn new(ctx: &Ctx<'js>, acknowledged: bool, verbose: bool) -> Result<Self> {
        let result: Object = ShellClass::ClientBulkWriteResult.construct(ctx, ())?;
        result.set("acknowledged", acknowledged)?;
        for (field, _) in COUNTS {
            result.set(field, 0)?;
        }
        for field in ["insertResults", "updateResults", "deleteResults"] {
            let value = if verbose { new_map(ctx)?.into_value() } else { Value::new_undefined(ctx.clone()) };
            result.set(field, value)?;
        }
        Ok(Self { result, verbose, write_errors: new_map(ctx)?, write_concern_errors: Array::new(ctx.clone())? })
    }

    pub(super) fn record_reply(&self, reply: &Object<'js>) -> Result<()> {
        for (field, source) in COUNTS {
            if let Some(count) = reply.get::<_, Option<f64>>(source)? {
                self.result.set(field, count + self.result.get::<_, f64>(field)?)?;
            }
        }
        if let Some(error) = reply.get::<_, Option<Object>>("writeConcernError")? {
            self.write_concern_errors.set(self.write_concern_errors.len(), write_error(&error)?)?;
        }
        Ok(())
    }

    pub(super) fn record_batch(&self, reply: &Object<'js>, ops: &Array<'js>, offset: usize) -> Result<()> {
        let cursor: Object = reply.get("cursor")?;
        let batch = match cursor.get::<_, Option<Array>>("firstBatch")? {
            Some(batch) => batch,
            None => cursor.get("nextBatch")?,
        };
        let ctx = reply.ctx();
        for row in batch.iter::<Object>() {
            let row = row?;
            let index: usize = row.get("idx")?;
            if row.get::<_, f64>("ok")? == 0.0 {
                call::<Value>(&self.write_errors, "set", (offset + index, write_error(&row)?))?;
            } else if self.verbose {
                let op: Object = ops.get(index)?;
                let (field, value) = if op.contains_key("insert")? {
                    let doc: Object = op.get("document")?;
                    ("insertResults", object!(ctx; "insertedId" => doc.get::<_, Value>("_id")?))
                } else if op.contains_key("delete")? {
                    ("deleteResults", object!(ctx; "deletedCount" => row.get::<_, Value>("n")?))
                } else {
                    let upsert: Option<Object> = row.get("upserted")?;
                    let update = object!(ctx; "matchedCount" => row.get::<_, Value>("n")?,
                        "modifiedCount" => row.get::<_, Option<f64>>("nModified")?.unwrap_or(0.0),
                        "didUpsert" => upsert.is_some());
                    if let Some(upsert) = upsert {
                        update.set("upsertedId", upsert.get::<_, Value>("_id")?)?;
                    }
                    ("updateResults", update)
                };
                call::<Value>(&self.result.get(field)?, "set", (offset + index, value))?;
            }
        }
        Ok(())
    }

    pub(super) fn error(&self, message: &str, cause: Option<Value<'js>>) -> Result<Error> {
        let ctx = self.result.ctx();
        let error =
            errors::construct(ctx, ErrorClass::MongoClientBulkWriteError, (message, Object::new(ctx.clone())?))?;
        error.set("writeConcernErrors", self.write_concern_errors.clone())?;
        error.set("writeErrors", self.write_errors.clone())?;
        if let Some(cause) = cause {
            let labels: Option<Array> = cause.as_object().map(|error| error.get("errorLabels")).transpose()?.flatten();
            if let Some(labels) = labels {
                for label in labels.iter::<Value>() {
                    call::<()>(&error, "addErrorLabel", (label?,))?;
                }
            }
            error.set("cause", cause)?;
        }
        let partial = Object::new(ctx.clone())?;
        for field in [
            "acknowledged",
            "insertedCount",
            "upsertedCount",
            "matchedCount",
            "modifiedCount",
            "deletedCount",
            "insertResults",
            "updateResults",
            "deleteResults",
        ] {
            partial.set(field, self.result.get::<_, Value>(field)?)?;
        }
        error.set("partialResult", partial)?;
        Ok(ctx.throw(error.into_value()))
    }

    /// The result, or an error that holds it when an operation failed.
    pub(super) fn finish(self) -> Result<Object<'js>> {
        if self.has_errors()? {
            return Err(self.error("Mongo client bulk write encountered errors during execution.", None)?);
        }
        Ok(self.result)
    }

    fn has_errors(&self) -> Result<bool> {
        Ok(self.has_write_errors()? || !self.write_concern_errors.is_empty())
    }

    pub(super) fn has_write_errors(&self) -> Result<bool> {
        Ok(self.write_errors.get::<_, usize>("size")? != 0)
    }
}

fn write_error<'js>(error: &Object<'js>) -> Result<Object<'js>> {
    Ok(object!(error.ctx(); "code" => error.get::<_, Value>("code")?, "message" => error.get::<_, Value>("errmsg")?))
}

pub(super) fn command_error(result: &BulkResult<'_>, error: Error) -> Error {
    if !error.is_exception() {
        return error;
    }
    let ctx = result.result.ctx();
    let cause = ctx.catch();
    if cause
        .as_object()
        .is_some_and(|object| object.get::<_, String>("name").ok().as_deref() == Some("MongoServerError"))
    {
        return result
            .error("Mongo client bulk write encountered an error during execution", Some(cause))
            .unwrap_or_else(|error| error);
    }
    ctx.throw(cause)
}
