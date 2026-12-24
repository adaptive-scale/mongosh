use rquickjs::{function::This, Coerced, Error, Exception, IntoJs, Object, Result, Value};

use super::{require_document, run_write, text, writes};
use crate::{
    classes::ShellClass,
    command::{wire_fields, Execution, Fields, OperationOptions},
    errors::{self, raise as throw, required, ErrorClass},
    handles::Collection,
    js::{
        array, assign, hidden as hide, nullish, number::to_index, object, property as get, truthy, typeof_name, Param,
    },
};
use plan::build_batches;
use reply::Outcome;

mod plan;
mod reply;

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

    fn fields(self) -> &'static Fields {
        [writes::INSERT_FIELDS, writes::UPDATE_FIELDS, writes::DELETE_FIELDS][self.index()]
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

fn execute_bulk<'js>(
    collection: &Collection<'js>,
    ops: &[Operation<'js>],
    options: Value<'js>,
    execution: Execution,
) -> Result<Object<'js>> {
    if ops.is_empty() {
        return Err(errors::argument(collection.ctx(), EMPTY_BATCH_ERROR));
    }
    let ordered = writes::ordered(&options)?;
    execute_batches(collection, ops, build_batches(ops, ordered)?, options, ordered, execution)
}

fn execute_batches<'js>(
    collection: &Collection<'js>,
    ops: &[Operation<'js>],
    batches: Vec<plan::Batch<'_, 'js>>,
    options: Value<'js>,
    ordered: bool,
    execution: Execution,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let mut outcome = Outcome::new(ctx, ordered)?;
    let concern = crate::command::write_concern(&collection.database(), &options)?;
    let inserts = ops
        .iter()
        .filter(|op| op.kind == Kind::Insert)
        .map(|op| Ok((op.index, get::<Value>(&op.payload, "_id")?)))
        .collect::<Result<Vec<_>>>()?;

    for batch in batches {
        let command = assign(
            ctx,
            (
                object!(ctx; batch.kind.command() => collection.name(),
                batch.kind.payload() => array(ctx, batch.ops.iter().map(|op| op.payload.clone()))?, "ordered" => ordered),
                wire_fields(ctx, &options, batch.kind.fields())?,
            ),
        )?;
        // Bulk writes forward this option only when it is true.
        if command.get::<_, Value>("bypassDocumentValidation")?.as_bool() == Some(false) {
            command.remove("bypassDocumentValidation")?;
        }
        let reply: Object = match run_write(collection, command, concern.clone(), execution) {
            Ok(reply) => reply,
            Err(Error::Exception) => {
                let error = ctx.catch();
                match error.as_object() {
                    // The batch was applied, so its reply still counts.
                    Some(object) if errors::is_instance(&error, ErrorClass::MongoWriteConcernError)? => {
                        object.get("result")?
                    }
                    Some(object) if !errors::is_instance(&error, ErrorClass::MongoshInterruptedError)? => {
                        return outcome.command_failure(object, inserts)
                    }
                    _ => return Err(ctx.throw(error)),
                }
            }
            Err(error) => return Err(error),
        };
        if outcome.record(&batch, &reply)? {
            break;
        }
    }

    outcome.finish(ctx, inserts, writes::acknowledged(concern.as_ref())?)
}

fn insert_many<'js>(
    collection: Collection<'js>,
    Param(docs): Param<'js>,
    Param(options): Param<'js>,
    legacy: bool,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let method = if legacy { "insert" } else { "insertMany" };
    if legacy {
        crate::warnings::deprecated(ctx, "Collection.insert() is deprecated. Use insertOne, insertMany, or bulkWrite.");
    }
    required(&format!("Collection.{method}"), &[&docs])?;
    let docs = match docs.as_array() {
        Some(docs) => docs.clone(),
        None if legacy => array(ctx, [docs])?,
        None => return Err(errors::argument(ctx, "Argument \"docs\" must be an array of documents")),
    };
    let resolved = OperationOptions::resolve_without_explain(&options)?;
    let mut ops = Vec::new();
    for index in 0..docs.len() {
        // Spreading an explicit undefined element yields an empty document.
        // A hole survives the shell's array map and is rejected by the driver.
        if !docs.as_object().contains_key(to_index(index))? {
            return Err(errors::argument(
                ctx,
                "Collection.insertMany() cannot be called with an array that has null/undefined values",
            ));
        }
        ops.push(Operation { kind: Kind::Insert, payload: writes::copy_with_id(docs.get(index)?)?, index });
    }
    let result = execute_bulk(&collection, &ops, options, resolved.execution)?;
    ShellClass::InsertManyResult
        .construct(ctx, (result.get::<_, Value>("acknowledged")?, result.get::<_, Value>("insertedIds")?))
}

fn bulk_operation<'js>(operation: Value<'js>, index: usize) -> Result<Operation<'js>> {
    const KEYS: [&str; 6] = ["insertOne", "replaceOne", "updateOne", "updateMany", "deleteOne", "deleteMany"];
    let ctx = operation.ctx();
    let error = || errors::argument(ctx, "Operation must be an object with an operation key");
    let operation = operation.as_object().filter(|_| !operation.is_function()).ok_or_else(error)?;
    let mut key = None;
    for candidate in KEYS {
        if operation.contains_key(candidate)? {
            key = Some(candidate);
            break;
        }
    }
    let key = key.ok_or_else(|| {
        errors::argument(ctx, "bulkWrite only supports insertOne, updateOne, updateMany, deleteOne, deleteMany")
    })?;
    let spec: Value = operation.get(key)?;
    if key == "insertOne" {
        if nullish(&spec) {
            return Err(errors::nullish_property(&spec, "document"));
        }
        let document: Value = get(&spec, "document")?;
        let document = if nullish(&document) { spec } else { document };
        return Ok(Operation { kind: Kind::Insert, payload: bulk_insert_document(document)?, index });
    }
    let obj = spec.as_object().filter(|_| !spec.is_function()).ok_or_else(error)?;
    let (kind, payload) = match key {
        "updateOne" | "updateMany" | "replaceOne" => {
            let replacement = key == "replaceOne";
            let multi = key == "updateMany";
            let filter: Value = obj.get("filter")?;
            require_document(&filter, "Selector must be a valid JavaScript object")?;
            let update: Value = obj.get(if replacement { "replacement" } else { "update" })?;
            require_document(&update, "Document must be a valid JavaScript object")?;
            check_bulk_update(&update, replacement)?;
            (Kind::Update, writes::update_statement(filter, update, &spec, multi)?.into_value())
        }
        "deleteOne" | "deleteMany" => {
            let limit = i32::from(key == "deleteOne").into_js(ctx)?;
            (Kind::Delete, writes::delete_statement(obj.get("filter")?, &spec, limit)?.into_value())
        }
        _ => unreachable!("a supported operation was selected"),
    };
    Ok(Operation { kind, payload, index })
}

fn check_bulk_update(update: &Value<'_>, replacement: bool) -> Result<()> {
    if replacement {
        if crate::write_batch::has_atomic_operators(update, crate::write_batch::UpdateInput::Collection)? {
            return Err(errors::argument(update.ctx(), "Replacement document must not use atomic operators"));
        }
        Ok(())
    } else {
        writes::check_update(update, false)
    }
}

fn bulk_insert_document(document: Value<'_>) -> Result<Value<'_>> {
    let ctx = document.ctx();
    if document.is_array() {
        return Err(errors::argument(ctx, "Operation passed in cannot be an Array"));
    }
    if document.is_null() {
        return Err(errors::nullish_property(&document, "_id"));
    }
    if !document.is_object() {
        let kind = typeof_name(&document);
        let text = document.get::<Coerced<String>>()?.0;
        return Err(Exception::throw_type(ctx, &format!("Cannot create property '_id' on {kind} '{text}'")));
    }
    writes::ensure_id(document)
}

fn bulk_write<'js>(
    This(collection): This<Collection<'js>>,
    Param(operations): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    required("Collection.bulkWrite", &[&operations])?;
    let Some(operations) = operations.as_array() else {
        return Err(errors::argument(ctx, "Argument \"operations\" must be an array of documents"));
    };
    let resolved = OperationOptions::resolve_without_explain(&options)?;
    let ops = operations
        .iter::<Value>()
        .enumerate()
        .map(|(index, operation)| bulk_operation(operation?, index))
        .collect::<Result<Vec<_>>>()?;
    let result = execute_bulk(&collection, &ops, options, resolved.execution)?;
    result.set("acknowledged", true)?;
    Ok(result)
}

mod legacy;
pub(super) use legacy::register;
