//! Cross-namespace bulk writes shared by Mongo and Session.

use rquickjs::{function::This, Array, Coerced, Ctx, Exception, Function, IntoJs, Object, Result, Value};
use write_batch::MAX_BSON_BYTES;

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{self, Operation, Session, WriteConcern},
    convert::Conv,
    errors::{self, ErrorClass},
    handles::Mongo,
    js::{
        assign, call, nullish,
        number::{to_index, to_u32},
        object, pick, truthy, typeof_name, Builtin, Param,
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

/// The part of the command that inserts, updates or deletes for one model.
fn operation<'js>(model: &Object<'js>) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let name = model.get::<_, Value>("name")?.as_string().map(rquickjs::String::to_string).transpose()?;
    match name.as_deref() {
        Some("insertOne") => insert_operation(model),
        Some(name @ ("updateOne" | "updateMany" | "replaceOne")) => update_operation(model, name),
        Some(name @ ("deleteOne" | "deleteMany")) => {
            let operation = object!(ctx; "delete" => 0, "multi" => name == "deleteMany");
            filter_and_options(operation, model, &["hint", "collation"])
        }
        // An unknown model yields an empty operation in the reference command.
        _ => Object::new(ctx.clone()),
    }
}

fn insert_operation<'js>(model: &Object<'js>) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let document: Value = model.get("document")?;
    let doc = properties(document.clone(), "_id")?;
    if !document.is_object() {
        let text = document.get::<Coerced<String>>()?.0;
        let kind = typeof_name(&document);
        return Err(Exception::throw_type(ctx, &format!("Cannot create property '_id' on {kind} '{text}'")));
    }
    write_batch::assign_id(&doc)?;
    Ok(object!(ctx; "insert" => 0, "document" => doc))
}

fn update_operation<'js>(model: &Object<'js>, name: &str) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let (replace, multi) = (name == "replaceOne", name == "updateMany");
    let update: Value = model.get(if replace { "replacement" } else { "update" })?;
    if write_batch::has_atomic_operators(&update, write_batch::UpdateInput::ClientBulk)? == replace {
        let message = if replace {
            "Client bulk write replace models must not contain atomic modifiers (start with $) and must not be empty."
        } else {
            "Client bulk write update models must only contain atomic modifiers (start with $) and must not be empty."
        };
        return Err(errors::thrown(ctx, ErrorClass::MongoAPIError, message));
    }
    let options: &[_] =
        if replace { &["hint", "upsert", "collation"] } else { &["hint", "upsert", "arrayFilters", "collation"] };
    let operation = object!(ctx; "update" => 0, "multi" => multi, "updateMods" => update);
    let operation = filter_and_options(operation, model, options)?;
    let sort: Value = if multi { Value::new_undefined(ctx.clone()) } else { model.get("sort")? };
    if !nullish(&sort) {
        operation.set("sort", crate::cursor::sort_document(sort, None)?)?;
    }
    Ok(operation)
}

/// Add the filter and the given options of a model to its operation.
fn filter_and_options<'js>(operation: Object<'js>, model: &Object<'js>, options: &[&str]) -> Result<Object<'js>> {
    let filter: Value = model.get("filter")?;
    if !nullish(&filter) {
        operation.set("filter", filter)?;
    }
    for &option in options {
        let value: Value = model.get(option)?;
        if truthy(&value)? {
            operation.set(option, value)?;
        }
    }
    Ok(operation)
}

const COUNTS: [(&str, &str); 5] = [
    ("insertedCount", "nInserted"),
    ("matchedCount", "nMatched"),
    ("modifiedCount", "nModified"),
    ("deletedCount", "nDeleted"),
    ("upsertedCount", "nUpserted"),
];

fn new_map<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    Builtin::Map.construct(ctx, ())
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

/// A bulk write that is being sent.
struct Sending<'a, 'js> {
    mongo: &'a Mongo<'js>,
    command: Object<'js>,
    session: Session,
    ordered: bool,
    acknowledged: bool,
    /// The number of operations that were sent before.
    offset: usize,
    result: BulkResult<'js>,
}

impl<'js> Sending<'_, 'js> {
    fn send(&mut self, batch: &BulkBatch<'js>) -> Result<()> {
        let Self { mongo, command, session, acknowledged, offset, result, .. } = self;
        command.set("ops", batch.ops.clone())?;
        command.set("nsInfo", batch.nsinfo.clone())?;
        let options =
            command::Options { operation: Operation::ClientBulkWrite, session: *session, ..Default::default() };
        let request = command::prepare(mongo, "admin", command.clone().into_value(), options)?;
        if !*acknowledged {
            native::run_command(request).map_err(|error| command_error(result, error))?;
            return Ok(());
        }
        let opened = native::cursor_open(request, native::CursorOptions::default())
            .map_err(|error| command_error(result, error))?;
        if let Some(first) = opened.first_batch {
            let first = first.get()?;
            result.record_reply(&first)?;
            result.record_batch(&first, &batch.ops, *offset)?;
        }
        // The local guard owns this cursor for the entire bulk reply.
        while let Some(reply) =
            native::cursor_more(mongo.ctx(), opened.handle.id(), Value::new_undefined(mongo.ctx().clone()))
                .map_err(|error| command_error(result, error))?
        {
            result.record_batch(&reply.get()?, &batch.ops, *offset)?;
        }
        *offset += batch.ops.len();
        if self.ordered && result.has_write_errors()? {
            return Err(result.error("Mongo client ordered bulk write encountered a write error.", None)?);
        }
        Ok(())
    }
}

pub(super) fn bulk_write<'js>(
    This(mongo): This<Mongo<'js>>,
    Param(models): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Object<'js>> {
    execute(&mongo, None, models, options)
}

pub(crate) fn session_bulk_write<'js>(
    This(session): This<crate::handles::Session<'js>>,
    Param(models): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Object<'js>> {
    execute(&session.mongo(), Some(&session), models, options)
}

/// The combinations of options that need a reply from the server.
fn check_unacknowledged(ctx: &Ctx<'_>, verbose: bool, ordered: bool, session: bool) -> Result<()> {
    if verbose || ordered {
        let incompatible = if verbose { "verbose results" } else { "ordered writes" };
        return Err(errors::argument(ctx, format!("Cannot request unacknowledged write concern and {incompatible}")));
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
            return Err(errors::argument(ctx, format!(
                "Client bulk write operation {} of length {op_size} exceeds the max bson object size of {MAX_BSON_BYTES}", name.0
            )));
        }
        // Account for both array keys and the namespace, even if it is reused.
        let size = op_size + sizing.measure_bulk_document(info.as_value())? + 16;
        Ok(Self { namespace, info, op, size })
    }
}

/// How many operations there are. An empty list is an error, but only a list that says so.
fn model_count(models: &Object<'_>) -> Result<u32> {
    let length: Value = models.get("length")?;
    if length.as_number() == Some(0.0) {
        return Err(errors::thrown(
            models.ctx(),
            ErrorClass::MongoClientBulkWriteExecutionError,
            "No client bulk write models were provided.",
        ));
    }
    Ok(to_u32(length.get::<Coerced<f64>>()?.0.ceil()))
}

fn execute<'js>(
    mongo: &Mongo<'js>,
    session: Option<&crate::handles::Session<'js>>,
    models: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let models = properties(models, "length")?;
    let length = model_count(&models)?;
    let opts = assign(ctx, (Object::new(ctx.clone())?, options))?;
    let verbose = opts.get::<_, Coerced<bool>>("verboseResults")?.0;
    let ordered_option: Value = opts.get("ordered")?;
    let ordered_option = if nullish(&ordered_option) { true.into_js(ctx)? } else { ordered_option };
    let ordered = truthy(&ordered_option)?;
    let concern = match opts.get::<_, Option<Object>>("writeConcern")? {
        some @ Some(_) => some,
        None => mongo.write_concern(),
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
    mongo.assert_open()?;
    let session = match session {
        Some(session) => Session { id: Some(session.active_id()?), in_transaction: session.in_transaction() },
        None => Session::default(),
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
    let mut sending = Sending { mongo, command, session, ordered, acknowledged, offset: 0, result };
    for index in 0..length {
        let entry = BulkEntry::new(&sizing, &properties(models.get(index)?, "namespace")?)?;
        if !batch.ops.is_empty() && !write_batch::fits(batch.ops.len(), batch.size, entry.size, MAX_COMMAND_BYTES) {
            sending.send(&batch)?;
            batch = BulkBatch::new(ctx, base_size)?;
        }
        batch.push(entry)?;
    }
    sending.send(&batch)?;
    sending.result.finish()
}
