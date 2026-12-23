//! Cross-namespace bulk writes shared by Mongo and Session.

use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Constructor, Ctx, Exception, Function, IntoJs, Object, Result, Value,
};
use write_batch::MAX_BSON_BYTES;

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{self, Operation, Session, WriteConcern},
    convert::Conv,
    errors::{self, ErrorClass},
    js::{
        argument, assign, call, nullish,
        number::{to_index, to_u32},
        object, pick, truthy, typeof_name, Builtin,
    },
    native, write_batch,
};
use reply::{command_error, BulkResult};

pub(super) fn register_result<'js>(ctx: &Ctx<'js>) -> Result<()> {
    ClassBuilder::new(ctx, ShellClass::ClientBulkWriteResult, "ClientBulkWriteResult")?
        .plain()
        .finish(0, |ctx: Ctx<'js>| Object::new(ctx))
        .map(drop)
}

fn properties<'js>(value: Value<'js>, key: &str) -> Result<Object<'js>> {
    let ctx = value.ctx().clone();
    if nullish(&value) {
        return Err(errors::nullish_property(&value, key));
    }
    if let Some(object) = value.as_object() {
        return Ok(object.clone());
    }
    Builtin::Object.get::<Function>(&ctx)?.call((value,))
}

fn operation<'js>(model: &Object<'js>) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let name = model.get::<_, Value>("name")?.as_string().map(rquickjs::String::to_string).transpose()?;
    let Some(name) = name.as_deref() else { return Object::new(ctx.clone()) };
    let (cmd, fields, has_sort) = match name {
        "insertOne" => {
            let document: Value = model.get("document")?;
            let doc = properties(document.clone(), "_id")?;
            if !document.is_object() {
                let text = document.get::<Coerced<String>>()?.0;
                let kind = typeof_name(&document);
                return Err(Exception::throw_type(ctx, &format!("Cannot create property '_id' on {kind} '{text}'")));
            }
            write_batch::assign_id(&doc)?;
            return Ok(object!(ctx; "insert" => 0, "document" => doc));
        }
        "updateOne" | "updateMany" | "replaceOne" => {
            let replace = name == "replaceOne";
            let update: Value = model.get(if replace { "replacement" } else { "update" })?;
            if write_batch::has_atomic_operators(&update, write_batch::UpdateInput::ClientBulk)? == replace {
                let message = if replace {
                    "Client bulk write replace models must not contain atomic modifiers (start with $) and must not be empty."
                } else {
                    "Client bulk write update models must only contain atomic modifiers (start with $) and must not be empty."
                };
                return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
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
    Builtin::Map.get::<Constructor>(ctx)?.construct(())
}

// Unlike document sequences, arrays are part of the BSON command body. Leave
// room for the envelope fields the driver adds when it sends the command.
const MAX_COMMAND_BYTES: usize = MAX_BSON_BYTES + 15 * 1024;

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

    fn push(&mut self, entry: BulkEntry<'js>) -> Result<()> {
        let BulkEntry { namespace, info, op, size } = entry;
        let index = match call::<Option<u32>>(&self.namespaces, "get", (namespace.clone(),))? {
            Some(index) => index,
            None => {
                let index = self.nsinfo.len();
                self.nsinfo.set(index, info)?;
                call::<Value>(&self.namespaces, "set", (namespace, index))?;
                to_index(index)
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

mod reply;

fn execute_batch<'js>(
    mongo: &Object<'js>,
    command: &Object<'js>,
    batch: &BulkBatch<'js>,
    offset: usize,
    session: Session,
    acknowledged: bool,
    result: &BulkResult<'js>,
) -> Result<()> {
    let ctx = mongo.ctx();
    command.set("ops", batch.ops.clone())?;
    command.set("nsInfo", batch.nsinfo.clone())?;
    let request = command::prepare(
        mongo,
        rquickjs::String::from_str(ctx.clone(), "admin")?.into_value(),
        command.clone().into_value(),
        command::Options { operation: Operation::ClientBulkWrite, session, ..Default::default() },
    )?;
    if !acknowledged {
        native::run_command(request).map_err(|error| command_error(result, error))?;
        return Ok(());
    }

    let opened =
        native::cursor_open(request, native::CursorOptions::default()).map_err(|error| command_error(result, error))?;
    if let Some(first) = opened.first_batch {
        let first = first.get()?;
        result.record_reply(&first)?;
        result.record_batch(&first, &batch.ops, offset)?;
    }
    // The local guard owns this cursor for the entire bulk reply.
    while let Some(reply) = native::cursor_more(ctx, opened.handle.id(), Value::new_undefined(ctx.clone()))
        .map_err(|error| command_error(result, error))?
    {
        result.record_batch(&reply.get()?, &batch.ops, offset)?;
    }
    Ok(())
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

/// The combinations of options that need a reply from the server.
fn check_unacknowledged(ctx: &Ctx<'_>, verbose: bool, ordered: bool, session: bool) -> Result<()> {
    if verbose || ordered {
        let incompatible = if verbose { "verbose results" } else { "ordered writes" };
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoInvalidArgumentError,
            format!("Cannot request unacknowledged write concern and {incompatible}"),
        ));
    }
    if session {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoAPIError,
            "Cannot have explicit session with unacknowledged writes",
        ));
    }
    Ok(())
}

/// One write of the bulk, as the command describes it.
struct BulkEntry<'js> {
    namespace: Value<'js>,
    info: Object<'js>,
    op: Object<'js>,
    size: usize,
}

impl<'js> BulkEntry<'js> {
    fn new(sizing: &Conv<'js>, model: &Object<'js>) -> Result<Self> {
        let ctx = model.ctx();
        let namespace: Value = model.get("namespace")?;
        let info = Object::new(ctx.clone())?;
        if !nullish(&namespace) {
            info.set("ns", namespace.clone())?;
        }
        let op = operation(model)?;
        let op_size = sizing.measure_bulk_document(op.as_value())?;
        if op_size > MAX_BSON_BYTES {
            let name: Coerced<String> = model.get("name")?;
            return Err(errors::thrown(ctx, ErrorClass::MongoInvalidArgumentError, format!(
                "Client bulk write operation {} of length {op_size} exceeds the max bson object size of {MAX_BSON_BYTES}", name.0
            )));
        }
        // Account for both array keys and the namespace, even if it is reused.
        let size = op_size + sizing.measure_bulk_document(info.as_value())? + 16;
        Ok(Self { namespace, info, op, size })
    }
}

fn execute<'js>(mongo: &Object<'js>, session: Option<&Object<'js>>, args: Vec<Value<'js>>) -> Result<Object<'js>> {
    const WRITE_ERROR: &str = "Mongo client ordered bulk write encountered a write error.";
    let ctx = mongo.ctx();
    let models = properties(argument(ctx, &args, 0), "length")?;
    let length: Value = models.get("length")?;
    if length.as_number() == Some(0.0) {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoClientBulkWriteExecutionError,
            "No client bulk write models were provided.",
        ));
    }
    let length = to_u32(length.get::<Coerced<f64>>()?.0.ceil());
    let opts = assign(ctx, (Object::new(ctx.clone())?, argument(ctx, &args, 1)))?;
    let verbose = opts.get::<_, Coerced<bool>>("verboseResults")?.0;
    let ordered_option: Value = opts.get("ordered")?;
    let ordered_option = if nullish(&ordered_option) { true.into_js(ctx)? } else { ordered_option };
    let ordered = truthy(&ordered_option)?;
    let concern = match opts.get::<_, Option<Object>>("writeConcern")? {
        some @ Some(_) => some,
        None => mongo.get("_writeConcern")?,
    };
    let acknowledged = match &concern {
        Some(concern) => concern.get::<_, Value>("w")?.as_number() != Some(0.0),
        None => true,
    };
    if !acknowledged {
        check_unacknowledged(ctx, verbose, ordered, session.is_some())?;
    }
    let result = BulkResult::new(ctx, acknowledged, verbose)?;
    if length == 0 {
        return Ok(result.result);
    }
    call::<()>(mongo, "_assertOpen", ())?;
    let session = if let Some(session) = session {
        call::<()>(session, "_assertActive", ())?;
        Session { id: Some(session.get("_handle")?), in_transaction: session.get("_inTransaction")? }
    } else {
        Session::default()
    };
    let command = object!(ctx; "bulkWrite" => 1, "errorsOnly" => !verbose, "ordered" => ordered_option);
    let command =
        assign(ctx, (command, pick(ctx, opts.into_value(), &["bypassDocumentValidation", "comment", "let"])?))?;
    if let Some(concern) = concern.filter(|_| !session.in_transaction) {
        command.set("writeConcern", WriteConcern::ClientBulk.normalize(&concern)?)?;
    }
    let sizing = Conv::new(ctx)?;
    let base_size = sizing.measure_bulk_document(command.as_value())? + 32;
    let mut batch = BulkBatch::new(ctx, base_size)?;
    let mut offset = 0;
    for index in 0..length {
        let entry = BulkEntry::new(&sizing, &properties(models.get(index)?, "namespace")?)?;
        if !batch.ops.is_empty() && !write_batch::fits(batch.ops.len(), batch.size, entry.size, MAX_COMMAND_BYTES) {
            execute_batch(mongo, &command, &batch, offset, session, acknowledged, &result)?;
            if ordered && result.has_write_errors()? {
                return Err(result.error(WRITE_ERROR, None)?);
            }
            offset += batch.ops.len();
            batch = BulkBatch::new(ctx, base_size)?;
        }
        batch.push(entry)?;
    }
    execute_batch(mongo, &command, &batch, offset, session, acknowledged, &result)?;
    if ordered && result.has_write_errors()? {
        return Err(result.error(WRITE_ERROR, None)?);
    }
    if result.has_errors()? {
        return Err(result.error("Mongo client bulk write encountered errors during execution.", None)?);
    }
    Ok(result.result)
}
