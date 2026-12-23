//! Account for replies in original operation order and build shell results.

use std::collections::HashSet;

use rquickjs::{Array, Ctx, Object, Result, Value};

use super::{get, hide, object, plan::Batch, throw, truthy, Kind};
use crate::{classes::ShellClass, collection::to_number, errors::ErrorClass, js::array, js::number::to_index};

struct Counts<'js> {
    inserted: f64,
    matched: f64,
    modified: f64,
    deleted: f64,
    upserted: usize,
    inserted_ids: Object<'js>,
    upserted_ids: Object<'js>,
}

impl<'js> Counts<'js> {
    fn new(ctx: &Ctx<'js>) -> Result<Self> {
        Ok(Self {
            inserted: 0.0,
            matched: 0.0,
            modified: 0.0,
            deleted: 0.0,
            upserted: 0,
            inserted_ids: Object::new(ctx.clone())?,
            upserted_ids: Object::new(ctx.clone())?,
        })
    }

    fn record(&mut self, batch: &Batch<'_, 'js>, reply: &Object<'js>) -> Result<()> {
        let n = to_number(reply.get("n")?)?;
        match batch.kind {
            Kind::Insert => self.inserted += n,
            Kind::Delete => self.deleted += n,
            Kind::Update => {
                let upserted: Value = reply.get("upserted")?;
                let count = if let Some(upserted) = upserted.as_array() {
                    for entry in upserted.iter::<Object>() {
                        let entry = entry?;
                        let index: usize = entry.get("index")?;
                        self.upserted_ids.set(batch.upsert_key(index, reply.ctx())?, entry.get::<_, Value>("_id")?)?;
                    }
                    upserted.len()
                } else {
                    0
                };
                self.upserted += count;
                self.matched += n - count as f64;
                self.modified += to_number(reply.get("nModified")?)?;
            }
        }
        Ok(())
    }

    fn to_object(&self) -> Result<Object<'js>> {
        let ctx = self.inserted_ids.ctx().clone();
        Ok(object!(&ctx; "insertedCount" => self.inserted, "matchedCount" => self.matched,
            "modifiedCount" => self.modified, "deletedCount" => self.deleted, "upsertedCount" => self.upserted,
            "insertedIds" => self.inserted_ids.clone(), "upsertedIds" => self.upserted_ids.clone()))
    }
}

pub(super) struct Outcome<'js> {
    ordered: bool,
    counts: Counts<'js>,
    write_errors: Array<'js>,
    failed: HashSet<usize>,
    concern_error: Option<Value<'js>>,
}

impl<'js> Outcome<'js> {
    pub(super) fn new(ctx: &Ctx<'js>, ordered: bool) -> Result<Self> {
        Ok(Self {
            ordered,
            counts: Counts::new(ctx)?,
            write_errors: Array::new(ctx.clone())?,
            failed: HashSet::new(),
            concern_error: None,
        })
    }

    /// Returns true when the write must stop dispatching batches.
    pub(super) fn record(&mut self, batch: &Batch<'_, 'js>, reply: &Object<'js>) -> Result<bool> {
        let ctx = reply.ctx();
        self.counts.record(batch, reply)?;
        let errors: Value = reply.get("writeErrors")?;
        if let Some(errors) = errors.as_array() {
            for error in errors.iter::<Object>() {
                let error = error?;
                let op = batch.operation(error.get("index")?, ctx)?;
                self.failed.insert(op.index);
                let details = object!(ctx; "index" => op.index, "code" => error.get::<_, Value>("code")?,
                    "errmsg" => error.get::<_, Value>("errmsg")?, "errInfo" => error.get::<_, Value>("errInfo")?, "op" => op.payload.clone());
                self.write_errors
                    .set(self.write_errors.len(), ShellClass::WriteError.construct::<Object>(ctx, (details,))?)?;
            }
        }
        let error: Value = reply.get("writeConcernError")?;
        if truthy(&error)? {
            self.concern_error = Some(error);
            return Ok(true);
        }
        Ok(self.ordered && !self.failed.is_empty())
    }

    pub(super) fn command_failure(self, error: &Object<'js>, inserts: Vec<(usize, Value<'js>)>) -> Result<Object<'js>> {
        let ctx = error.ctx();
        self.record_inserted_ids(inserts)?;
        let details: Value = error.get("errorResponse")?;
        let message: Value = error.get("message")?;
        let result = self.driver_result(self.counts.to_object()?, Array::new(ctx.clone())?)?;
        Err(throw(ctx, ErrorClass::MongoBulkWriteError, (message, details, result)))
    }

    fn driver_result(&self, counts: Object<'js>, concerns: Array<'js>) -> Result<Object<'js>> {
        let ctx = counts.ctx();
        let result: Object = ShellClass::DriverBulkWriteResult.construct(ctx, (counts.clone(),))?;
        let raw = object!(ctx; "ok" => 1, "writeErrors" => self.write_errors.clone(), "writeConcernErrors" => concerns);
        for (field, count) in [
            ("nInserted", "insertedCount"),
            ("nMatched", "matchedCount"),
            ("nModified", "modifiedCount"),
            ("nRemoved", "deletedCount"),
            ("nUpserted", "upsertedCount"),
        ] {
            raw.set(field, counts.get::<_, Value>(count)?)?;
        }
        for (field, ids) in [("insertedIds", &self.counts.inserted_ids), ("upserted", &self.counts.upserted_ids)] {
            let entries = Array::new(ctx.clone())?;
            for entry in ids.props::<String, Value>() {
                let (index, id) = entry?;
                let index = index.parse::<u32>().expect("BSON bulk indexes are numeric");
                entries.set(entries.len(), object!(ctx; "index" => index, "_id" => id))?;
            }
            raw.set(field, entries)?;
        }
        hide(&result, "result", raw)?;
        Ok(result)
    }

    /// Like the Node driver, report the ID of every insert that no write error
    /// rules out, including inserts in batches that were never sent.
    fn record_inserted_ids(&self, inserts: Vec<(usize, Value<'js>)>) -> Result<()> {
        let first_error = self.failed.iter().copied().min();
        for (position, (index, id)) in inserts.into_iter().enumerate() {
            let key = if self.ordered { index } else { position };
            // The Node driver slices ordered insert IDs using the first
            // write error's original operation index. For unordered bulks it
            // compares that index against the dense insert ID keys.
            let include = match first_error {
                Some(first) if self.ordered => position < first,
                Some(_) => !self.failed.contains(&key),
                None => true,
            };
            if include {
                self.counts.inserted_ids.set(to_index(key), id)?;
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        self,
        ctx: &Ctx<'js>,
        inserts: Vec<(usize, Value<'js>)>,
        acknowledged: bool,
    ) -> Result<Object<'js>> {
        self.record_inserted_ids(inserts)?;
        let counts = self.counts.to_object()?;
        if self.concern_error.is_none() && self.write_errors.is_empty() {
            return ShellClass::BulkWriteResult.construct(ctx, (acknowledged, counts));
        }
        let error = match &self.concern_error {
            Some(error) => error.clone(),
            None => self.write_errors.get(0)?,
        };
        let message: Value = get(&error, "errmsg")?;
        let details = object!(ctx; "code" => get::<Value>(&error, "code")?);
        let concerns = if let Some(error) = &self.concern_error {
            details.set("message", message.clone())?;
            array(ctx, [error.clone()])?
        } else {
            details.set("writeErrors", self.write_errors.clone())?;
            Array::new(ctx.clone())?
        };
        let result = self.driver_result(counts, concerns)?;
        Err(throw(ctx, ErrorClass::MongoBulkWriteError, (message, details, result)))
    }
}
