//! Legacy bulk builder and its public result classes.

use rquickjs::{function::This, object::Accessor, Array, Ctx, Error, Exception, IntoJs, Object, Result, Value};

use super::{
    build_batches, bulk_insert_document, bulk_write, check_bulk_update, execute_batches, insert_many, plan,
    require_document, Kind, Operation, EMPTY_BATCH_ERROR,
};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::Execution,
    errors::{self, required, ErrorClass, ErrorCode},
    handles::Collection,
    js::{array, assign, call, constructor as class, copy, hidden as hide, method, object, truthy, Param},
};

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

fn bulk_insert<'js>(This(bulk): This<Object<'js>>, Param(document): Param<'js>) -> Result<Object<'js>> {
    required("Bulk.insert", &[&document])?;
    push(bulk, Kind::Insert, bulk_insert_document(document)?)
}

fn bulk_find<'js>(This(bulk): This<Object<'js>>, Param(query): Param<'js>) -> Result<Object<'js>> {
    let ctx = bulk.ctx().clone();
    required("Bulk.find", &[&query])?;
    if !truthy(&query)? {
        return Err(errors::argument(&ctx, "Bulk find operation must specify a selector"));
    }
    ShellClass::BulkFindOp.construct(&ctx, (bulk, query))
}

fn execute<'js>(This(bulk): This<Object<'js>>, Param(_write_concern): Param<'js>) -> Result<Object<'js>> {
    let ctx = bulk.ctx();
    if truthy(&bulk.get("_executed")?)? {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoBatchReExecutionError,
            "This batch has already been executed, create new batch to execute",
        ));
    }
    let ops = bulk_ops(&bulk)?;
    if ops.is_empty() {
        return Err(errors::argument(ctx, EMPTY_BATCH_ERROR));
    }
    let ordered: Value = bulk.get("_ordered")?;
    let ordered = truthy(&ordered)?;
    let batches = build_batches(&ops, ordered)?;
    // On success the driver discards dispatched batches and exposes the
    // current batch, or the current batch of each kind for unordered writes.
    let save = |batch: &plan::Batch<'_, 'js>| -> Result<_> {
        let operations = batch
            .ops
            .iter()
            .map(|op| Operation { kind: op.kind, payload: op.payload.clone(), index: op.index }.into_object());
        let operations = array(ctx, operations)?;
        Ok(object!(ctx; "type" => batch.kind.command(), "ops" => operations, "bytes" => batch.bytes))
    };
    bulk.set("_batches", array(ctx, plan::remaining(&batches, ordered).into_iter().map(save))?)?;
    bulk.set("_executed", true)?;
    let result = execute_batches(
        &bulk.get::<_, Collection>("_collection")?,
        &ops,
        batches,
        object!(ctx; "ordered" => ordered).into_value(),
        ordered,
        Execution::default(),
    )?;
    bulk.set("_completed", true)?;
    Ok(result)
}

fn operations<'js>(This(bulk): This<Object<'js>>) -> Result<Array<'js>> {
    let ctx = bulk.ctx();
    if !truthy(&bulk.get("_completed")?)? {
        return Err(errors::coded(
            ctx,
            ErrorClass::MongoshInvalidInputError,
            ErrorCode::InvalidOperation,
            "Cannot call getOperations on an unexecuted Bulk operation",
        ));
    }
    let result = Array::new(ctx.clone())?;
    for batch in bulk.get::<_, Array>("_batches")?.iter::<Object>() {
        let batch = batch?;
        let ops: Array = batch.get("ops")?;
        let payloads = ops.iter::<Object>().map(|op| op?.get::<_, Value>("payload"));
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

fn finder_push<'js>(
    This(finder): This<Object<'js>>,
    Param(kind): Param<'js>,
    Param(payload): Param<'js>,
) -> Result<Object<'js>> {
    let statement: Object = finder.get("_statement")?;
    let payload = assign(finder.ctx(), (payload, statement))?.into_value();
    let bulk = push(finder.get("_bulk")?, Kind::parse(&kind)?, payload)?;
    finder.set("_selector", Value::new_undefined(finder.ctx().clone()))?;
    Ok(bulk)
}

fn finder_update<'js>(finder: Object<'js>, update: Value<'js>, method: &str) -> Result<Object<'js>> {
    let ctx = finder.ctx();
    let replacement = method == "replaceOne";
    let argument = if replacement { "BulkFindOp.replacement" } else { "BulkFindOp.update" };
    required(argument, &[&update])?;
    let selector: Value = finder.get("_selector")?;
    require_document(&selector, "Selector must be a valid JavaScript object")?;
    if update.is_null() && method != "update" {
        return Err(Exception::throw_type(ctx, "Cannot convert undefined or null to object"));
    }
    if method != "updateOne" {
        require_document(&update, "Document must be a valid JavaScript object")?;
    }
    if method != "update" {
        check_bulk_update(&update, replacement)?;
    }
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
        copy(&err, &value, &["code", "index", "errmsg", "op"])?;
        Ok::<_, Error>(value)
    })?;
    method(&proto, "toString", 0, |This(o): This<Object<'js>>| {
        Ok::<_, Error>(format!("WriteError({})", json_string(call(&o, "toJSON", ())?)?))
    })?;
    let ctor = class(proto, "WriteError", 1, |ctx: Ctx<'js>, error: Value<'js>| {
        Ok::<_, Error>(object!(&ctx; "err" => error))
    })?;
    ShellClass::WriteError.define(ctx, ctor)
}

fn result<'js>(ctx: &Ctx<'js>) -> Result<()> {
    ClassBuilder::new(ctx, ShellClass::BulkWriteResult, "BulkWriteResult")?.plain().finish(
        2,
        |ctx: Ctx<'js>, acknowledged: Value<'js>, counts: Object<'js>| -> Result<Object<'js>> {
            let result = object!(&ctx; "acknowledged" => acknowledged);
            copy(
                &counts,
                &result,
                &[
                    "insertedCount",
                    "insertedIds",
                    "matchedCount",
                    "modifiedCount",
                    "deletedCount",
                    "upsertedCount",
                    "upsertedIds",
                ],
            )?;
            Ok(result)
        },
    )?;
    let driver_proto = Object::new(ctx.clone())?;
    method(&driver_proto, "getRawResponse", 0, |This(result): This<Object<'js>>| result.get::<_, Object>("result"))?;
    method(&driver_proto, "getWriteErrors", 0, |This(result): This<Object<'js>>| {
        result.get::<_, Object>("result")?.get::<_, Array>("writeErrors")
    })?;
    method(&driver_proto, "getWriteErrorCount", 0, |This(result): This<Object<'js>>| {
        call::<Array>(&result, "getWriteErrors", ()).map(|errors| errors.len())
    })?;
    method(&driver_proto, "hasWriteErrors", 0, |This(result): This<Object<'js>>| {
        call::<Array>(&result, "getWriteErrors", ()).map(|errors| !errors.is_empty())
    })?;
    method(&driver_proto, "getWriteConcernError", 0, |This(result): This<Object<'js>>| {
        let raw: Object = result.get("result")?;
        raw.get::<_, Array>("writeConcernErrors")?.get::<Value>(0)
    })?;
    driver_proto.prop(
        "ok",
        Accessor::from(|This(result): This<Object<'js>>| result.get::<_, Object>("result")?.get::<_, Value>("ok"))
            .configurable(),
    )?;
    let ctor =
        class(driver_proto, "BulkWriteResult", 1, |ctx: Ctx<'js>, counts: Object<'js>| -> Result<Object<'js>> {
            let result = Object::new(ctx)?;
            copy(
                &counts,
                &result,
                &[
                    "insertedCount",
                    "matchedCount",
                    "modifiedCount",
                    "deletedCount",
                    "upsertedCount",
                    "upsertedIds",
                    "insertedIds",
                ],
            )?;
            Ok(result)
        })?;
    ShellClass::DriverBulkWriteResult.define(ctx, ctor)
}

/// Set a field of the statement that the next update or delete queues.
fn set_option<'js>(finder: Object<'js>, name: &str, value: impl IntoJs<'js>) -> Result<Object<'js>> {
    finder.get::<_, Object>("_statement")?.set(name, value)?;
    Ok(finder)
}

fn finder_delete<'js>(finder: Object<'js>, limit: i32) -> Result<Object<'js>> {
    let selector: Value = finder.get("_selector")?;
    if selector.is_undefined() {
        return Err(errors::argument(finder.ctx(), "Selector must be a valid JavaScript object"));
    }
    let payload = object!(finder.ctx(); "q" => selector, "limit" => limit);
    call(&finder, "_push", ("delete", payload))
}

fn finder_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::BulkFindOp, "Bulk Find Operation")?.manual("js-bulk");
    class.printable(|| "BulkFindOp")?;
    crate::js::methods! { in class;
        "_push"(2) => finder_push;
        "arrayFilters"(1) => |This(finder), Param(filters)| set_option(finder, "arrayFilters", filters), "Sets the array filters for the following update.";
        "collation"(1) => |This(finder), Param(collation)| set_option(finder, "collation", collation), "Sets the collation for the following operation.";
        "hint"(1) => |This(finder), Param(index)| {
            required("BulkFindOp.hint", &[&index])?;
            set_option(finder, "hint", index)
        }, "Sets the index to use for the following operation.";
        "upsert"(0) => |This(finder)| set_option(finder, "upsert", true), "Makes the following update or replace an upsert.";
        "delete"(0) => |This(finder)| finder_delete(finder, 0), "Queues a delete of every matching document.";
        "deleteOne"(0) => |This(finder)| finder_delete(finder, 1), "Queues a delete of the first matching document.";
        "remove"(0) => |This(finder): This<Object<'js>>| call::<Object>(&finder, "delete", ()), "Alias of delete.";
        "removeOne"(0) => |This(finder): This<Object<'js>>| call::<Object>(&finder, "deleteOne", ()), "Alias of deleteOne.";
        "replaceOne"(1) => |This(finder), Param(update)| finder_update(finder, update, "replaceOne"), "Queues a replacement of the first matching document.";
        "updateOne"(1) => |This(finder), Param(update)| finder_update(finder, update, "updateOne"), "Queues an update of the first matching document.";
        "update"(1) => |This(finder), Param(update)| finder_update(finder, update, "update"), "Queues an update of every matching document.";
    }
    class.finish(2, finder).map(drop)
}

fn bulk_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::Bulk, "Bulk Operations Builder")?.manual("js-bulk");
    class.printable(|This(bulk): This<Object<'js>>| call::<Value>(&bulk, "toJSON", ()))?;
    crate::js::methods! { in class;
        "insert"(1) => bulk_insert, "Queues an insert.";
        "find"(1) => bulk_find, "Selects the documents the next queued update or delete applies to.";
        "execute"(1) => execute, "Runs the queued operations and returns a BulkWriteResult.";
        "getOperations"(0) => operations, "Returns the batches that were sent, after execute().";
        "toJSON"(0) => to_json, "Returns the number of queued operations and batches.";
        "toString"(0) => |This(bulk): This<Object<'js>>| json_string(call(&bulk, "toJSON", ())?), "Returns toJSON() as a string.";
    }
    class.finish(2, bulk_constructor).map(drop)
}

fn start_bulk<'js>(collection: &Collection<'js>, ordered: bool) -> Result<Object<'js>> {
    ShellClass::Bulk.construct(collection.ctx(), (collection.clone(), ordered))
}

pub(in crate::collection) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    let ctx = class.proto.ctx();
    write_error(ctx)?;
    result(ctx)?;
    finder_class(ctx)?;
    bulk_class(ctx)?;
    crate::js::methods! { in class;
        "insertMany"(2) => |This(collection), documents, options| insert_many(collection, documents, options, false), "Inserts an array of documents.";
        "insert"(2) => |This(collection), documents, options| insert_many(collection, documents, options, true), "Deprecated. Inserts one or more documents; use insertOne or insertMany.";
        "bulkWrite"(2) => bulk_write, "Runs a list of insert, update, replace and delete operations in one call.";
        "initializeOrderedBulkOp"(0) => |This(collection): This<Collection<'js>>| start_bulk(&collection, true), "Starts a bulk operation whose writes run in order and stop on the first error.";
        "initializeUnorderedBulkOp"(0) => |This(collection): This<Collection<'js>>| start_bulk(&collection, false), "Starts a bulk operation whose writes may run in any order.";
    }
    Ok(())
}
