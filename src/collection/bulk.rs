use std::collections::HashSet;

use rquickjs::object::Accessor;

use super::*;

use crate::{convert::Conv, write_batch};
// Leave room for the command envelope in the server's BSON document limit.
const MAX_BATCH_BYTES: usize = write_batch::MAX_BSON_BYTES - 16 * 1024;
const EMPTY_BATCH_ERROR: &str = "Invalid BulkOperation, Batch cannot be empty";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Insert,
    Update,
    Delete,
}

impl Kind {
    fn index(self) -> usize {
        match self {
            Self::Insert => 0,
            Self::Update => 1,
            Self::Delete => 2,
        }
    }

    fn command(self) -> &'static str {
        ["insert", "update", "delete"][self.index()]
    }

    fn payload(self) -> &'static str {
        ["documents", "updates", "deletes"][self.index()]
    }

    fn parse(value: &Value<'_>) -> Result<Self> {
        match text(value.clone())?.as_str() {
            "insert" => Ok(Self::Insert),
            "update" => Ok(Self::Update),
            "delete" => Ok(Self::Delete),
            _ => Err(Exception::throw_type(value.ctx(), "invalid bulk operation type")),
        }
    }
}

struct Operation<'js> {
    kind: Kind,
    payload: Value<'js>,
    index: usize,
}

impl<'js> Operation<'js> {
    fn from_object(operation: Object<'js>) -> Result<Self> {
        Ok(Self {
            kind: Kind::parse(&operation.get("type")?)?,
            payload: operation.get("payload")?,
            index: operation.get("index")?,
        })
    }

    fn into_object(self) -> Result<Object<'js>> {
        let ctx = self.payload.ctx().clone();
        Ok(object!(&ctx; "type" => self.kind.command(), "payload" => self.payload, "index" => self.index))
    }
}

struct Batch<'a, 'js> {
    kind: Kind,
    ops: Vec<&'a Operation<'js>>,
    bytes: usize,
}

impl<'a, 'js> Batch<'a, 'js> {
    fn new(kind: Kind) -> Self {
        Self { kind, ops: Vec::new(), bytes: 0 }
    }

    fn can_fit(&self, kind: Kind, bytes: usize) -> bool {
        self.kind == kind && write_batch::fits(self.ops.len(), self.bytes, bytes, MAX_BATCH_BYTES)
    }
    fn operation(&self, index: usize, ctx: &Ctx<'_>) -> Result<&'a Operation<'js>> {
        self.ops
            .get(index)
            .copied()
            .ok_or_else(|| Exception::throw_type(ctx, "cannot read property 'index' of undefined"))
    }

    fn upsert_key(&self, index: usize, ctx: &Ctx<'_>) -> Result<u32> {
        self.operation(index, ctx)?;
        // mongosh offsets the batch-local index by the first operation's
        // original position, even when unordered writes group by command.
        Ok((self.ops[0].index + index) as u32)
    }
}

fn build_batches<'a, 'js>(ops: &'a [Operation<'js>], ordered: bool) -> Result<Vec<Batch<'a, 'js>>> {
    let mut batches: Vec<Batch<'a, 'js>> = Vec::new();
    let mut open: [Option<Batch<'a, 'js>>; 3] = Default::default();
    let sizing = match ops {
        [first, _, ..] => Some(Conv::new(first.payload.ctx())?),
        _ => None,
    };
    for op in ops {
        // Keep the sizing visit separate from execution. Hooks and getters can
        // supply a different document when the command is sent.
        let size = if let Some(sizing) = &sizing {
            let payload = if op.kind == Kind::Insert {
                op.payload.clone()
            } else {
                object!(op.payload.ctx(); "d" => op.payload.clone()).into_value()
            };
            sizing.measure_bulk_document(&payload)?
        } else {
            0
        };
        let batch = if ordered {
            if !batches.last().is_some_and(|batch| batch.can_fit(op.kind, size)) {
                batches.push(Batch::new(op.kind));
            }
            batches.last_mut().expect("a batch was selected")
        } else {
            let slot = &mut open[op.kind.index()];
            if slot.as_ref().is_some_and(|batch| !batch.can_fit(op.kind, size)) {
                batches.extend(slot.take());
            }
            slot.get_or_insert_with(|| Batch::new(op.kind))
        };
        batch.ops.push(op);
        batch.bytes += size;
    }
    // Full batches have already been queued. Flush the remaining unordered
    // batches in insert, update, delete order.
    batches.extend(open.into_iter().flatten());
    Ok(batches)
}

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

    fn into_object(self) -> Result<Object<'js>> {
        let ctx = self.inserted_ids.ctx().clone();
        Ok(object!(&ctx; "insertedCount" => self.inserted, "matchedCount" => self.matched,
            "modifiedCount" => self.modified, "deletedCount" => self.deleted, "upsertedCount" => self.upserted,
            "insertedIds" => self.inserted_ids, "upsertedIds" => self.upserted_ids))
    }
}

fn execute_bulk<'js>(collection: &Object<'js>, ops: &[Operation<'js>], options: Value<'js>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    if ops.is_empty() {
        return Err(argument_error(ctx, EMPTY_BATCH_ERROR));
    }
    // Larger bulks already visit the filter while measuring their BSON payloads.
    if let [op] = ops {
        if op.kind != Kind::Insert {
            crate::convert::prepare_query(&get::<Value>(&op.payload, "q")?)?;
        }
    }
    let ordered = get::<Value>(&options, "ordered")?.as_bool() != Some(false);
    let mut counts = Counts::new(ctx)?;
    let write_errors = Array::new(ctx.clone())?;
    let mut failed = HashSet::new();
    let mut attempted = HashSet::new();
    let mut concern_error = Value::new_null(ctx.clone());
    let shared = pick(ctx, options.clone(), &["bypassDocumentValidation", "comment", "let", "maxTimeMS"])?;
    let concern: Value = call(collection, "_writeConcern", (options,))?;
    let inserts = ops
        .iter()
        .filter(|op| op.kind == Kind::Insert)
        .map(|op| Ok((op.index, get::<Value>(&op.payload, "_id")?)))
        .collect::<Result<Vec<_>>>()?;

    for batch in build_batches(ops, ordered)? {
        let command = assign(
            ctx,
            (
                object!(ctx; batch.kind.command() => name(collection)?,
                batch.kind.payload() => array(ctx, batch.ops.iter().map(|op| op.payload.clone()))?, "ordered" => ordered),
                shared.clone(),
            ),
        )?;
        if !concern.is_undefined() {
            command.set("writeConcern", concern.clone())?;
        }
        let reply: Object = run_write(collection, command)?;
        attempted.extend(batch.ops.iter().map(|op| op.index));
        counts.record(&batch, &reply)?;
        let errors: Value = reply.get("writeErrors")?;
        if let Some(errors) = errors.as_array() {
            for error in errors.iter::<Object>() {
                let error = error?;
                let op = batch.operation(error.get("index")?, ctx)?;
                failed.insert(op.index);
                let details = object!(ctx; "index" => op.index, "code" => error.get::<_, Value>("code")?,
                    "errmsg" => error.get::<_, Value>("errmsg")?, "errInfo" => error.get::<_, Value>("errInfo")?, "op" => op.payload.clone());
                write_errors.set(write_errors.len(), construct::<Object>(ctx, "WriteError", (details,))?)?;
            }
        }
        let error: Value = reply.get("writeConcernError")?;
        if truthy(&error)? {
            concern_error = error;
            break;
        }
        if ordered && !failed.is_empty() {
            break;
        }
    }

    let first_error = failed.iter().copied().min().unwrap_or(usize::MAX);
    for (position, (index, id)) in inserts.into_iter().enumerate() {
        let written = if ordered { index < first_error } else { !failed.contains(&index) };
        if written && attempted.contains(&index) {
            counts.inserted_ids.set(if ordered { index as u32 } else { position as u32 }, id)?;
        }
    }
    let counts = counts.into_object()?;
    let failed_concern = truthy(&concern_error)?;
    if failed_concern || !write_errors.is_empty() {
        let error = if failed_concern { concern_error.clone() } else { write_errors.get(0)? };
        let message: Value = get(&error, "errmsg")?;
        let details = object!(ctx; "code" => get::<Value>(&error, "code")?);
        if failed_concern {
            details.set("message", message.clone())?;
        } else {
            details.set("writeErrors", write_errors)?;
        }
        let result: Object = construct(ctx, "DriverBulkWriteResult", (counts,))?;
        let concerns = if failed_concern { array(ctx, [concern_error])? } else { Array::new(ctx.clone())? };
        hide(&result, "result", object!(ctx; "writeConcernErrors" => concerns))?;
        return Err(throw(ctx, "MongoBulkWriteError", (message, details, result)));
    }
    construct(ctx, "BulkWriteResult", (writes::concern_acknowledged(&concern)?, counts))
}

fn insert_many<'js>(
    collection: Object<'js>,
    docs: Value<'js>,
    options: Value<'js>,
    legacy: bool,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let method = if legacy { "insert" } else { "insertMany" };
    if legacy {
        internal::<()>(
            ctx,
            "deprecated",
            ("Collection.insert() is deprecated. Use insertOne, insertMany, or bulkWrite.",),
        )?;
    }
    required(ctx, method, std::slice::from_ref(&docs), 1)?;
    let docs = match docs.as_array() {
        Some(docs) => docs.clone(),
        None if legacy => array(ctx, [docs])?,
        None => return Err(argument_error(ctx, "Argument \"docs\" must be an array of documents")),
    };
    reject_operation_session(&options)?;
    let mut ops = Vec::new();
    for index in 0..docs.len() {
        // Spreading an explicit undefined element yields an empty document.
        // A hole survives the shell's array map and is rejected by the driver.
        if !docs.as_object().contains_key(index as u32)? {
            return Err(argument_error(
                ctx,
                "Collection.insertMany() cannot be called with an array that has null/undefined values",
            ));
        }
        ops.push(Operation { kind: Kind::Insert, payload: writes::copy_with_id(docs.get(index)?)?, index });
    }
    let result = execute_bulk(&collection, &ops, options)?;
    construct(
        ctx,
        "InsertManyResult",
        (result.get::<_, Value>("acknowledged")?, result.get::<_, Value>("insertedIds")?),
    )
}

fn bulk_operation<'js>(operation: Value<'js>, index: usize) -> Result<Operation<'js>> {
    let ctx = operation.ctx();
    let error = || argument_error(ctx, "Operation must be an object with an operation key");
    let operation = operation.as_object().filter(|_| !operation.is_function()).ok_or_else(error)?;
    let key = operation.keys::<String>().next().transpose()?.filter(|key| !key.is_empty()).ok_or_else(error)?;
    let spec: Value = operation.get(key.as_str())?;
    if key == "insertOne" {
        if crate::js::nullish(&spec) {
            let value = if spec.is_null() { "null" } else { "undefined" };
            return Err(Exception::throw_type(ctx, &format!("Cannot read properties of {value} (reading 'document')")));
        }
        let document: Value = get(&spec, "document")?;
        let document = if crate::js::nullish(&document) { spec } else { document };
        return Ok(Operation { kind: Kind::Insert, payload: bulk_insert_document(document)?, index });
    }
    let obj = spec.as_object().filter(|_| !spec.is_function()).ok_or_else(error)?;
    let (kind, payload) = match key.as_str() {
        "updateOne" | "updateMany" | "replaceOne" => {
            let replacement = key == "replaceOne";
            let multi = key == "updateMany";
            let filter: Value = obj.get("filter")?;
            require_document(&filter, "Selector must be a valid JavaScript object")?;
            let statement_options = writes::update_statement_options(ctx, spec.clone(), multi)?;
            let update: Value = obj.get(if replacement { "replacement" } else { "update" })?;
            require_document(&update, "Document must be a valid JavaScript object")?;
            writes::check_update(&update, replacement)?;
            let statement = object!(ctx; "q" => filter, "u" => update);
            if multi {
                statement.set("multi", true)?;
            }
            (Kind::Update, assign(ctx, (statement, statement_options))?.into_value())
        }
        "deleteOne" | "deleteMany" => {
            let limit = i32::from(key == "deleteOne").into_js(ctx)?;
            (Kind::Delete, writes::delete_statement(obj.get("filter")?, spec, limit)?.into_value())
        }
        _ => {
            return Err(argument_error(
                ctx,
                "bulkWrite only supports insertOne, updateOne, updateMany, deleteOne, deleteMany",
            ))
        }
    };
    Ok(Operation { kind, payload, index })
}

fn bulk_insert_document(document: Value<'_>) -> Result<Value<'_>> {
    let ctx = document.ctx();
    if document.is_array() {
        return Err(argument_error(ctx, "Operation passed in cannot be an Array"));
    }
    if document.is_null() {
        return Err(Exception::throw_type(ctx, "Cannot read properties of null (reading '_id')"));
    }
    if !document.is_object() {
        let kind = crate::js::typeof_name(&document);
        let text = document.get::<Coerced<String>>()?.0;
        return Err(Exception::throw_type(ctx, &format!("Cannot create property '_id' on {kind} '{text}'")));
    }
    writes::ensure_id(document)
}

fn bulk_write<'js>(
    This(collection): This<Object<'js>>,
    operations: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    required(ctx, "bulkWrite", std::slice::from_ref(&operations), 1)?;
    let Some(operations) = operations.as_array() else {
        return Err(argument_error(ctx, "Argument \"operations\" must be an array of documents"));
    };
    reject_operation_session(&options)?;
    let ops = operations
        .iter::<Value>()
        .enumerate()
        .map(|(index, operation)| bulk_operation(operation?, index))
        .collect::<Result<Vec<_>>>()?;
    execute_bulk(&collection, &ops, options)
}

mod legacy;
pub(super) use legacy::register;
