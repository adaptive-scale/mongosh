//! Cross-namespace bulk writes shared by Mongo and Session.

use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Constructor, Ctx, Error, Exception, Function, IntoJs, Object, Result, Value,
};

use super::{argument, assign, call, truthy};
use crate::{
    bson_bindings, errors,
    js::{nullish, object, pick, typeof_name},
    native,
};

fn properties<'js>(value: Value<'js>, key: &str) -> Result<Object<'js>> {
    let ctx = value.ctx().clone();
    if nullish(&value) {
        let kind = if value.is_null() { "null" } else { "undefined" };
        return Err(Exception::throw_type(&ctx, &format!("Cannot read properties of {kind} (reading '{key}')")));
    }
    if let Some(object) = value.as_object() {
        return Ok(object.clone());
    }
    ctx.globals().get::<_, Function>("Object")?.call((value,))
}

fn atomic_document(doc: &Value<'_>) -> Result<bool> {
    let ctx = doc.ctx();
    if nullish(doc) {
        return Err(Exception::throw_type(ctx, "Cannot convert undefined or null to object"));
    }
    let keys: Array = call(&ctx.globals().get("Object")?, "keys", (doc.clone(),))?;
    Ok(keys.get::<Option<String>>(0)?.is_some_and(|key| key.starts_with('$')))
}

fn has_atomic_operators(doc: &Value<'_>) -> Result<bool> {
    if let Some(pipeline) = doc.as_array() {
        for stage in pipeline.iter::<Value>() {
            if atomic_document(&stage?)? {
                return Ok(true);
            }
        }
        Ok(false)
    } else {
        atomic_document(doc)
    }
}

fn operation<'js>(model: &Object<'js>) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let name = model.get::<_, Value>("name")?.as_string().map(|name| name.to_string()).transpose()?;
    let Some(name) = name.as_deref() else { return Object::new(ctx.clone()) };
    let (cmd, fields, has_sort) = match name {
        "insertOne" => {
            let document: Value = model.get("document")?;
            let doc = properties(document.clone(), "_id")?;
            if !document.is_object() {
                let text = document.get::<Coerced<String>>()?.0;
                let kind = typeof_name(&document);
                let text = if document.is_string() { format!("'{text}'") } else { text };
                return Err(Exception::throw_type(ctx, &format!("Cannot create property '_id' on {kind} {text}")));
            }
            if nullish(&doc.get("_id")?) {
                doc.set("_id", bson_bindings::constructor(ctx, "ObjectId")?.construct::<_, Value>(())?)?;
            }
            return Ok(object!(ctx; "insert" => 0, "document" => doc));
        }
        "updateOne" | "updateMany" | "replaceOne" => {
            let replace = name == "replaceOne";
            let update: Value = model.get(if replace { "replacement" } else { "update" })?;
            if has_atomic_operators(&update)? == replace {
                let message = if replace {
                    "Client bulk write replace models must not contain atomic modifiers (start with $) and must not be empty."
                } else {
                    "Client bulk write update models must only contain atomic modifiers (start with $) and must not be empty."
                };
                return Err(errors::raise(ctx, "MongoAPIError", (message,)));
            }
            let cmd = object!(ctx; "update" => 0, "multi" => name == "updateMany", "updateMods" => update);
            let fields: &[_] = if replace {
                &["hint", "upsert", "collation"]
            } else {
                &["hint", "upsert", "arrayFilters", "collation"]
            };
            (cmd, fields, name != "updateMany")
        }
        "deleteOne" | "deleteMany" => {
            (object!(ctx; "delete" => 0, "multi" => name == "deleteMany"), &["hint", "collation"][..], false)
        }
        // An unknown model yields an empty operation in the reference command.
        _ => return Object::new(ctx.clone()),
    };
    let filter: Value = model.get("filter")?;
    if !nullish(&filter) {
        cmd.set("filter", filter)?;
    }
    for &field in fields {
        let value: Value = model.get(field)?;
        if truthy(&value)? {
            cmd.set(field, value)?;
        }
    }
    if has_sort {
        let sort: Value = model.get("sort")?;
        if !nullish(&sort) {
            cmd.set("sort", crate::cursor::format_sort(ctx.clone(), Rest(vec![sort]))?)?;
        }
    }
    Ok(cmd)
}

const COUNTS: [(&str, &str); 5] = [
    ("insertedCount", "nInserted"),
    ("matchedCount", "nMatched"),
    ("modifiedCount", "nModified"),
    ("deletedCount", "nDeleted"),
    ("upsertedCount", "nUpserted"),
];

fn new_map<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let intrinsics: Object = crate::engine::msh(ctx).get("intrinsics")?;
    intrinsics.get::<_, Constructor>("Map")?.construct(())
}

// Unlike document sequences, arrays are part of the BSON command body. Leave
// room for the envelope fields the driver adds when it sends the command.
const MAX_BSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_COMMAND_BYTES: usize = MAX_BSON_BYTES + 15 * 1024;
const MAX_BATCH_OPERATIONS: usize = 100_000;

struct BulkBatch<'js> {
    namespaces: Object<'js>,
    nsinfo: Array<'js>,
    ops: Array<'js>,
    size: usize,
}

impl<'js> BulkBatch<'js> {
    fn new(ctx: &Ctx<'js>, size: usize) -> Result<Self> {
        Ok(Self { namespaces: new_map(ctx)?, nsinfo: Array::new(ctx.clone())?, ops: Array::new(ctx.clone())?, size })
    }

    fn push(&mut self, namespace: Value<'js>, entry: Object<'js>, op: Object<'js>, size: usize) -> Result<()> {
        let index = match call::<Option<u32>>(&self.namespaces, "get", (namespace.clone(),))? {
            Some(index) => index,
            None => {
                let index = self.nsinfo.len();
                self.nsinfo.set(index, entry)?;
                call::<Value>(&self.namespaces, "set", (namespace, index))?;
                index as u32
            }
        };
        if let Some(key) = op.keys::<String>().next().transpose()? {
            op.set(key, index)?;
        }
        self.ops.set(self.ops.len(), op)?;
        self.size += size;
        Ok(())
    }
}

struct BulkResult<'js> {
    result: Object<'js>,
    write_errors: Object<'js>,
    write_concern_errors: Array<'js>,
    verbose: bool,
}

impl<'js> BulkResult<'js> {
    fn new(ctx: &Ctx<'js>, acknowledged: bool, verbose: bool) -> Result<Self> {
        let result = object!(ctx; "acknowledged" => acknowledged);
        for (field, _) in COUNTS {
            result.set(field, 0)?;
        }
        for field in ["insertResults", "updateResults", "deleteResults"] {
            let value = if verbose { new_map(ctx)?.into_value() } else { Value::new_undefined(ctx.clone()) };
            result.set(field, value)?;
        }
        Ok(Self { result, verbose, write_errors: new_map(ctx)?, write_concern_errors: Array::new(ctx.clone())? })
    }

    fn record_reply(&self, reply: &Object<'js>) -> Result<()> {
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

    fn record_batch(&self, reply: &Object<'js>, ops: &Array<'js>, offset: usize) -> Result<()> {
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

    fn error(&self, message: &str, cause: Option<Value<'js>>) -> Result<Error> {
        let ctx = self.result.ctx();
        let error = errors::construct(ctx, "MongoClientBulkWriteError", (message, Object::new(ctx.clone())?))?;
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

    fn has_write_errors(&self) -> Result<bool> {
        Ok(self.write_errors.get::<_, usize>("size")? != 0)
    }
}

fn write_error<'js>(error: &Object<'js>) -> Result<Object<'js>> {
    Ok(object!(error.ctx(); "code" => error.get::<_, Value>("code")?, "message" => error.get::<_, Value>("errmsg")?))
}

fn command_error(result: &BulkResult<'_>, error: Error) -> Error {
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

fn execute_batch<'js>(
    mongo: &Object<'js>,
    command: &Object<'js>,
    batch: &BulkBatch<'js>,
    offset: usize,
    options: &Object<'js>,
    acknowledged: bool,
    result: &BulkResult<'js>,
) -> Result<()> {
    let ctx = mongo.ctx();
    let client = mongo.get("_clientId")?;
    command.set("ops", batch.ops.clone())?;
    command.set("nsInfo", batch.nsinfo.clone())?;
    if !acknowledged {
        native::run_command(ctx, client, "admin", command.as_value(), options)
            .map_err(|error| command_error(result, error))?;
        return Ok(());
    }

    let opened = native::cursor_open(ctx, client, "admin", command.as_value(), options.as_value())
        .map_err(|error| command_error(result, error))?;
    let outcome = (|| {
        if let Some(first) = opened.first_batch {
            let first = first.get()?;
            result.record_reply(&first)?;
            result.record_batch(&first, &batch.ops, offset)?;
        }
        while let Some(reply) = native::cursor_more(ctx, opened.handle, Value::new_undefined(ctx.clone()))
            .map_err(|error| command_error(result, error))?
        {
            result.record_batch(&reply.get()?, &batch.ops, offset)?;
        }
        Ok(())
    })();
    native::cursor_close(opened.handle);
    outcome
}

pub(super) fn bulk_write<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    execute(&mongo, None, args)
}

pub(crate) fn session_bulk_write<'js>(
    This(session): This<Object<'js>>,
    Rest(args): Rest<Value<'js>>,
) -> Result<Object<'js>> {
    execute(&session.get("_mongo")?, Some(&session), args)
}

fn execute<'js>(mongo: &Object<'js>, session: Option<&Object<'js>>, args: Vec<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let models = properties(argument(ctx, &args, 0), "length")?;
    let length: Value = models.get("length")?;
    if length.as_number() == Some(0.0) {
        return Err(errors::raise(
            ctx,
            "MongoClientBulkWriteExecutionError",
            ("No client bulk write models were provided.",),
        ));
    }
    let length = length.get::<Coerced<f64>>()?.0.ceil() as usize;
    let input_opts = argument(ctx, &args, 1);
    let opts = assign(ctx, (Object::new(ctx.clone())?, input_opts))?;
    let verbose = opts.get::<_, Coerced<bool>>("verboseResults")?.0;
    let ordered: Value = opts.get("ordered")?;
    let ordered = if nullish(&ordered) { true.into_js(ctx)? } else { ordered };
    let concern = match opts.get::<_, Option<Object>>("writeConcern")? {
        some @ Some(_) => some,
        None => mongo.get("_writeConcern")?,
    };
    let acknowledged = match &concern {
        Some(concern) => concern.get::<_, Value>("w")?.as_number() != Some(0.0),
        None => true,
    };
    if !acknowledged {
        if verbose || truthy(&ordered)? {
            let incompatible = if verbose { "verbose results" } else { "ordered writes" };
            return Err(errors::raise(
                ctx,
                "MongoInvalidArgumentError",
                (format!("Cannot request unacknowledged write concern and {incompatible}"),),
            ));
        }
        if session.is_some() {
            return Err(errors::raise(
                ctx,
                "MongoAPIError",
                ("Cannot have explicit session with unacknowledged writes",),
            ));
        }
    }
    let result = BulkResult::new(ctx, acknowledged, verbose)?;
    if length == 0 {
        return Ok(result.result);
    }
    call::<()>(mongo, "_assertOpen", ())?;
    let exec_options = Object::new(ctx.clone())?;
    let in_transaction = if let Some(session) = session {
        call::<()>(session, "_assertActive", ())?;
        exec_options.set("session", session.get::<_, Value>("_handle")?)?;
        exec_options.set("readPreference", object!(ctx; "mode" => "primary"))?;
        session.get::<_, bool>("_inTransaction")?
    } else {
        false
    };
    let command = object!(ctx; "bulkWrite" => 1, "errorsOnly" => !verbose, "ordered" => ordered.clone());
    let command =
        assign(ctx, (command, pick(ctx, opts.into_value(), &["bypassDocumentValidation", "comment", "let"])?))?;
    if let Some(concern) = concern.filter(|_| !in_transaction) {
        let wire_concern = pick(ctx, concern.clone().into_value(), &["w"])?;
        for (old, new) in [("wtimeout", "wtimeoutMS"), ("j", "journal")] {
            let value: Value = concern.get(new)?;
            let value: Value = if nullish(&value) { concern.get(old)? } else { value };
            if !nullish(&value) {
                wire_concern.set(old, value)?;
            }
        }
        command.set("writeConcern", wire_concern)?;
    }
    let base_size = native::bson_size(ctx, command.as_value())? as usize + 32;
    let mut batch = BulkBatch::new(ctx, base_size)?;
    let mut offset = 0;
    let ordered = truthy(&ordered)?;
    for model_index in 0..length {
        let model = properties(models.get(model_index as u32)?, "namespace")?;
        let namespace: Value = model.get("namespace")?;
        let entry = Object::new(ctx.clone())?;
        if !nullish(&namespace) {
            entry.set("ns", namespace.clone())?;
        }
        let op = operation(&model)?;
        let op_size = native::bson_size(ctx, op.as_value())? as usize;
        if op_size > MAX_BSON_BYTES {
            let name: Coerced<String> = model.get("name")?;
            return Err(errors::raise(ctx, "MongoInvalidArgumentError", (format!(
                "Client bulk write operation {} of length {op_size} exceeds the max bson object size of {MAX_BSON_BYTES}", name.0
            ),)));
        }
        // Account for both array keys and the namespace, even if it is reused.
        let size = op_size + native::bson_size(ctx, entry.as_value())? as usize + 16;
        if !batch.ops.is_empty() && (batch.ops.len() == MAX_BATCH_OPERATIONS || batch.size + size > MAX_COMMAND_BYTES) {
            execute_batch(mongo, &command, &batch, offset, &exec_options, acknowledged, &result)?;
            if ordered && result.has_write_errors()? {
                return Err(result.error("Mongo client ordered bulk write encountered a write error.", None)?);
            }
            offset += batch.ops.len();
            batch = BulkBatch::new(ctx, base_size)?;
        }
        batch.push(namespace, entry, op, size)?;
    }
    execute_batch(mongo, &command, &batch, offset, &exec_options, acknowledged, &result)?;
    if ordered && result.has_write_errors()? {
        return Err(result.error("Mongo client ordered bulk write encountered a write error.", None)?);
    }
    if result.has_write_errors()? || !result.write_concern_errors.is_empty() {
        return Err(result.error("Mongo client bulk write encountered errors during execution.", None)?);
    }
    Ok(result.result)
}
