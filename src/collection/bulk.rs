use std::collections::HashSet;

use rquickjs::object::Accessor;

use super::*;

const MAX_WRITE_BATCH_SIZE: usize = 100_000;
// Leave room for the command envelope in the server's BSON document limit.
const MAX_BATCH_BYTES: f64 = (16 * 1024 * 1024 - 16 * 1024) as f64;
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
    bytes: f64,
}

impl Batch<'_, '_> {
    fn new(kind: Kind) -> Self {
        Self { kind, ops: Vec::new(), bytes: 0.0 }
    }

    fn can_fit(&self, kind: Kind, bytes: f64) -> bool {
        self.kind == kind && self.ops.len() < MAX_WRITE_BATCH_SIZE && self.bytes + bytes <= MAX_BATCH_BYTES
    }
}

fn build_batches<'a, 'js>(ops: &'a [Operation<'js>], ordered: bool) -> Result<Vec<Batch<'a, 'js>>> {
    let mut batches: Vec<Batch<'a, 'js>> = Vec::new();
    let mut open: [Option<Batch<'a, 'js>>; 3] = Default::default();
    for op in ops {
        let ctx = op.payload.ctx();
        let size = if ops.len() <= 1 {
            0.0
        } else {
            let payload = if op.kind == Kind::Insert {
                op.payload.clone()
            } else {
                object!(ctx; "d" => op.payload.clone()).into_value()
            };
            crate::native::bson_size(ctx, &payload)?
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
                        batch_operation(batch, index, reply.ctx())?;
                        // mongosh offsets the batch-local index by the first
                        // operation's original position.
                        self.upserted_ids.set((batch.ops[0].index + index) as u32, entry.get::<_, Value>("_id")?)?;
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

fn batch_operation<'a, 'js>(batch: &Batch<'a, 'js>, index: usize, ctx: &Ctx<'js>) -> Result<&'a Operation<'js>> {
    batch.ops.get(index).copied().ok_or_else(|| Exception::throw_type(ctx, "cannot read property 'index' of undefined"))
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
                let op = batch_operation(&batch, error.get("index")?, ctx)?;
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

fn bulk_constructor<'js>(ctx: Ctx<'js>, collection: Value<'js>, ordered: Value<'js>) -> Result<Object<'js>> {
    let bulk = Object::new(ctx.clone())?;
    hide(&bulk, "_collection", collection)?;
    hide(&bulk, "_ordered", ordered)?;
    hide(&bulk, "_ops", Array::new(ctx.clone())?)?;
    hide(&bulk, "_executed", false)?;
    hide(&bulk, "_completed", false)?;
    hide(&bulk, "_batches", Array::new(ctx)?)?;
    Ok(bulk)
}

fn bulk_ops<'js>(bulk: &Object<'js>) -> Result<Vec<Operation<'js>>> {
    bulk.get::<_, Array>("_ops")?.iter::<Object>().map(|op| Operation::from_object(op?)).collect()
}

fn to_json<'js>(This(bulk): This<Object<'js>>) -> Result<Object<'js>> {
    let ops = bulk_ops(&bulk)?;
    let batches = if bulk.get::<_, bool>("_completed")? {
        bulk.get::<_, Array>("_batches")?.len()
    } else {
        build_batches(&ops, truthy(&bulk.get("_ordered")?)?)?.len()
    };
    let mut counts = [0; 3];
    for op in &ops {
        counts[op.kind.index()] += 1;
    }
    Ok(
        object!(bulk.ctx(); "nInsertOps" => counts[0], "nUpdateOps" => counts[1], "nRemoveOps" => counts[2], "nBatches" => batches),
    )
}

fn json_string(value: Value<'_>) -> Result<String> {
    value
        .ctx()
        .json_stringify(value.clone())?
        .map(|string| string.to_string())
        .transpose()
        .map(Option::unwrap_or_default)
}

fn push<'js>(bulk: Object<'js>, kind: Kind, payload: Value<'js>) -> Result<Object<'js>> {
    let ops: Array = bulk.get("_ops")?;
    let index = ops.len();
    ops.set(index, Operation { kind, payload, index }.into_object()?)?;
    Ok(bulk)
}

fn bulk_insert<'js>(This(bulk): This<Object<'js>>, document: Value<'js>) -> Result<Object<'js>> {
    helper_required(bulk.ctx(), "Bulk.insert", &document)?;
    push(bulk, Kind::Insert, bulk_insert_document(document)?)
}

fn bulk_find<'js>(This(bulk): This<Object<'js>>, query: Value<'js>) -> Result<Object<'js>> {
    let ctx = bulk.ctx().clone();
    helper_required(&ctx, "Bulk.find", &query)?;
    if query.is_null() {
        return Err(argument_error(&ctx, "Bulk find operation must specify a selector"));
    }
    construct(&ctx, "BulkFindOp", (bulk, query))
}

fn helper_required(ctx: &Ctx<'_>, method: &str, value: &Value<'_>) -> Result<()> {
    if value.is_undefined() {
        return Err(invalid(ctx, format!("Missing required argument at position 0 ({method})")));
    }
    Ok(())
}

fn execute<'js>(This(bulk): This<Object<'js>>, _write_concern: Value<'js>) -> Result<Object<'js>> {
    let ctx = bulk.ctx();
    if truthy(&bulk.get("_executed")?)? {
        return Err(throw(
            ctx,
            "MongoBatchReExecutionError",
            ("This batch has already been executed, create new batch to execute",),
        ));
    }
    let ops = bulk_ops(&bulk)?;
    if ops.is_empty() {
        return Err(argument_error(ctx, EMPTY_BATCH_ERROR));
    }
    let ordered: Value = bulk.get("_ordered")?;
    let ordered = truthy(&ordered)?;
    let batches = build_batches(&ops, ordered)?;
    // On success the driver discards dispatched batches and exposes the
    // current batch, or the current batch of each kind for unordered writes.
    let remaining: Vec<_> = if ordered {
        batches.last().into_iter().collect()
    } else {
        [Kind::Insert, Kind::Update, Kind::Delete]
            .into_iter()
            .filter_map(|kind| batches.iter().rfind(|batch| batch.kind == kind))
            .collect()
    };
    let saved = Array::new(ctx.clone())?;
    for (index, batch) in remaining.into_iter().enumerate() {
        let operations = batch
            .ops
            .iter()
            .map(|op| Operation { kind: op.kind, payload: op.payload.clone(), index: op.index }.into_object());
        let operations = array(ctx, operations.collect::<Result<Vec<_>>>()?)?;
        saved.set(index, object!(ctx; "type" => batch.kind.command(), "ops" => operations, "bytes" => batch.bytes))?;
    }
    bulk.set("_batches", saved)?;
    bulk.set("_executed", true)?;
    let result = execute_bulk(&bulk.get("_collection")?, &ops, object!(ctx; "ordered" => ordered).into_value())?;
    bulk.set("_completed", true)?;
    Ok(result)
}

fn operations<'js>(This(bulk): This<Object<'js>>) -> Result<Array<'js>> {
    let ctx = bulk.ctx();
    if !truthy(&bulk.get("_completed")?)? {
        return Err(throw(
            ctx,
            "MongoshInvalidInputError",
            ("Cannot call getOperations on an unexecuted Bulk operation", "COMMON-10002"),
        ));
    }
    let result = Array::new(ctx.clone())?;
    for batch in bulk.get::<_, Array>("_batches")?.iter::<Object>() {
        let batch = batch?;
        let ops: Array = batch.get("ops")?;
        let payloads = ops.iter::<Object>().map(|op| op?.get::<_, Value>("payload")).collect::<Result<Vec<_>>>()?;
        result.set(
            result.len(),
            object!(ctx;
            "originalZeroIndex" => ops.get::<Object>(0)?.get::<_, Value>("index")?,
            "batchType" => Kind::parse(&batch.get("type")?)?.index() + 1,
            "operations" => array(ctx, payloads)?),
        )?;
    }
    Ok(result)
}

fn finder<'js>(ctx: Ctx<'js>, bulk: Value<'js>, selector: Value<'js>) -> Result<Object<'js>> {
    let finder = Object::new(ctx.clone())?;
    hide(&finder, "_bulk", bulk)?;
    hide(&finder, "_selector", selector)?;
    hide(&finder, "_statement", Object::new(ctx)?)?;
    Ok(finder)
}

fn finder_push<'js>(This(finder): This<Object<'js>>, kind: Value<'js>, payload: Value<'js>) -> Result<Object<'js>> {
    let statement: Object = finder.get("_statement")?;
    let payload = assign(finder.ctx(), (payload, statement))?.into_value();
    push(finder.get("_bulk")?, Kind::parse(&kind)?, payload)
}

fn finder_update<'js>(finder: Object<'js>, update: Value<'js>, method: &str) -> Result<Object<'js>> {
    let ctx = finder.ctx();
    helper_required(ctx, &format!("BulkFindOp.{method}"), &update)?;
    let selector: Value = finder.get("_selector")?;
    require_document(&selector, "Selector must be a valid JavaScript object")?;
    writes::check_update(&update, method == "replaceOne")?;
    let payload = object!(ctx; "q" => selector, "u" => update);
    if method == "update" {
        payload.set("multi", true)?;
    }
    call(&finder, "_push", ("update", payload))
}

fn write_error<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let proto = Object::new(ctx.clone())?;
    for name in ["code", "index", "errmsg", "errInfo"] {
        proto.prop(
            name,
            Accessor::from(move |This(o): This<Object<'js>>| o.get::<_, Object>("err")?.get::<_, Value>(name))
                .configurable(),
        )?;
    }
    method(&proto, "getOperation", 0, |This(o): This<Object<'js>>| o.get::<_, Object>("err")?.get::<_, Value>("op"))?;
    method(&proto, "toJSON", 0, |This(o): This<Object<'js>>| {
        let err: Object = o.get("err")?;
        let value = Object::new(o.ctx().clone())?;
        for key in ["code", "index", "errmsg", "op"] {
            value.set(key, err.get::<_, Value>(key)?)?;
        }
        Ok::<_, Error>(value)
    })?;
    method(&proto, "toString", 0, |This(o): This<Object<'js>>| {
        Ok::<_, Error>(format!("WriteError({})", json_string(call(&o, "toJSON", ())?)?))
    })?;
    msh(ctx).set(
        "WriteError",
        class(proto, "WriteError", 1, |ctx: Ctx<'js>, error: Value<'js>| {
            Ok::<_, Error>(object!(&ctx; "err" => error))
        })?,
    )
}

fn result<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let ctor = class(
        Object::new(ctx.clone())?,
        "BulkWriteResult",
        2,
        |ctx: Ctx<'js>, acknowledged: Value<'js>, counts: Object<'js>| -> Result<Object<'js>> {
            let result = object!(&ctx; "acknowledged" => acknowledged);
            for key in [
                "insertedCount",
                "insertedIds",
                "matchedCount",
                "modifiedCount",
                "deletedCount",
                "upsertedCount",
                "upsertedIds",
            ] {
                result.set(key, counts.get::<_, Value>(key)?)?;
            }
            Ok(result)
        },
    )?;
    describe(&ctor, "BulkWriteResult", None, &[], true)?;
    msh(ctx).set("BulkWriteResult", ctor)?;
    let driver_proto = Object::new(ctx.clone())?;
    method(&driver_proto, "getWriteConcernError", 0, |This(result): This<Object<'js>>| {
        let raw: Object = result.get("result")?;
        raw.get::<_, Array>("writeConcernErrors")?.get::<Value>(0)
    })?;
    msh(ctx).set(
        "DriverBulkWriteResult",
        class(driver_proto, "BulkWriteResult", 1, |ctx: Ctx<'js>, counts: Object<'js>| -> Result<Object<'js>> {
            let result = Object::new(ctx)?;
            for key in [
                "insertedCount",
                "matchedCount",
                "modifiedCount",
                "deletedCount",
                "upsertedCount",
                "upsertedIds",
                "insertedIds",
            ] {
                result.set(key, counts.get::<_, Value>(key)?)?;
            }
            Ok(result)
        })?,
    )
}

fn finder_class<'js>(ctx: &Ctx<'js>, symbol: Symbol<'js>) -> Result<()> {
    let proto = Object::new(ctx.clone())?;
    proto.prop(symbol, Property::from(Function::new(ctx.clone(), || "BulkFindOp")?).writable().configurable())?;
    method(&proto, "_push", 2, positional!(finder_push; 0, 1))?;
    for method_name in ["collation", "arrayFilters", "hint"] {
        method(
            &proto,
            method_name,
            1,
            positional!(|This(finder): This<Object<'js>>, value: Value<'js>| {
            finder.get::<_, Object>("_statement")?.set(method_name, value)?;
            Ok::<_, Error>(finder)
        }; 0),
        )?;
    }
    method(&proto, "upsert", 0, |This(finder): This<Object<'js>>| {
        finder.get::<_, Object>("_statement")?.set("upsert", true)?;
        Ok::<_, Error>(finder)
    })?;
    for (method_name, limit) in [("delete", 0), ("deleteOne", 1)] {
        method(&proto, method_name, 0, move |This(finder): This<Object<'js>>| {
            let payload = object!(finder.ctx(); "q" => finder.get::<_, Value>("_selector")?, "limit" => limit);
            call::<Object>(&finder, "_push", ("delete", payload))
        })?;
    }
    for (alias, target) in [("remove", "delete"), ("removeOne", "deleteOne")] {
        method(&proto, alias, 0, move |This(finder): This<Object<'js>>| call::<Object>(&finder, target, ()))?;
    }
    for method_name in ["replaceOne", "updateOne", "update"] {
        method(
            &proto,
            method_name,
            1,
            positional!(|This(finder), update| finder_update(finder, update, method_name); 0),
        )?;
    }
    let ctor = class(proto, "BulkFindOp", 2, finder)?;
    describe(&ctor, "Bulk Find Operation", Some("js-bulk"), FIND_METHODS, false)?;
    msh(ctx).set("BulkFindOp", ctor)
}

pub(super) fn register<'js>(collection: &Object<'js>) -> Result<()> {
    let ctx = collection.ctx();
    write_error(ctx)?;
    result(ctx)?;
    let symbol: Symbol = msh(ctx).get::<_, Object>("symbols")?.get("asPrintable")?;
    finder_class(ctx, symbol.clone())?;
    let proto = Object::new(ctx.clone())?;
    proto.prop(
        symbol,
        Property::from(Function::new(ctx.clone(), |This(bulk): This<Object<'js>>| call::<Value>(&bulk, "toJSON", ()))?)
            .writable()
            .configurable(),
    )?;
    method(&proto, "toJSON", 0, to_json)?;
    method(&proto, "toString", 0, |This(bulk): This<Object<'js>>| json_string(call(&bulk, "toJSON", ())?))?;
    method(&proto, "insert", 1, positional!(bulk_insert; 0))?;
    method(&proto, "find", 1, positional!(bulk_find; 0))?;
    method(&proto, "execute", 1, positional!(execute; 0))?;
    method(&proto, "getOperations", 0, operations)?;
    let ctor = class(proto, "Bulk", 2, bulk_constructor)?;
    describe(&ctor, "Bulk Operations Builder", Some("js-bulk"), BULK_METHODS, false)?;
    msh(ctx).set("Bulk", ctor)?;
    method(collection, "insertMany", 2, positional!(|This(c), docs, opts| insert_many(c, docs, opts, false); 0, 1))?;
    method(collection, "insert", 2, positional!(|This(c), docs, opts| insert_many(c, docs, opts, true); 0, 1))?;
    method(collection, "bulkWrite", 2, positional!(bulk_write; 0, 1))?;
    for (name, ordered) in [("initializeOrderedBulkOp", true), ("initializeUnorderedBulkOp", false)] {
        method(collection, name, 0, move |This(collection): This<Object<'js>>| {
            construct::<Object>(collection.ctx(), "Bulk", (collection.clone(), ordered))
        })?;
    }
    Ok(())
}

const FIND_METHODS: &[(&str, &str)] = &[
    ("arrayFilters", "Sets the array filters for the following update."),
    ("collation", "Sets the collation for the following operation."),
    ("delete", "Queues a delete of every matching document."),
    ("deleteOne", "Queues a delete of the first matching document."),
    ("hint", "Sets the index to use for the following operation."),
    ("remove", "Alias of delete."),
    ("removeOne", "Alias of deleteOne."),
    ("replaceOne", "Queues a replacement of the first matching document."),
    ("updateOne", "Queues an update of the first matching document."),
    ("update", "Queues an update of every matching document."),
    ("upsert", "Makes the following update or replace an upsert."),
];

const BULK_METHODS: &[(&str, &str)] = &[
    ("insert", "Queues an insert."),
    ("find", "Selects the documents the next queued update or delete applies to."),
    ("execute", "Runs the queued operations and returns a BulkWriteResult."),
    ("getOperations", "Returns the batches that were sent, after execute()."),
    ("toJSON", "Returns the number of queued operations and batches."),
    ("toString", "Returns toJSON() as a string."),
];
