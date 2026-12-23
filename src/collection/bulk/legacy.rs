//! Legacy bulk builder and its public result classes.

use rquickjs::{function::This, object::Accessor, Array, Ctx, Error, Exception, Object, Result, Value};

use super::{
    array, build_batches, bulk_insert_document, bulk_write, check_bulk_update, execute_batches, insert_many, plan,
    require_document, Kind, Operation, EMPTY_BATCH_ERROR,
};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::Execution,
    errors::{self, invalid, ErrorClass, ErrorCode},
    handles::Collection,
    js::{assign, call, constructor as class, hidden as hide, method, object, truthy},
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

fn bulk_insert<'js>(This(bulk): This<Object<'js>>, document: Value<'js>) -> Result<Object<'js>> {
    helper_required(bulk.ctx(), "Bulk.insert", &document)?;
    push(bulk, Kind::Insert, bulk_insert_document(document)?)
}

fn bulk_find<'js>(This(bulk): This<Object<'js>>, query: Value<'js>) -> Result<Object<'js>> {
    let ctx = bulk.ctx().clone();
    helper_required(&ctx, "Bulk.find", &query)?;
    if !truthy(&query)? {
        return Err(errors::argument(&ctx, "Bulk find operation must specify a selector"));
    }
    ShellClass::BulkFindOp.construct(&ctx, (bulk, query))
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
    let saved = Array::new(ctx.clone())?;
    for (index, batch) in plan::remaining(&batches, ordered).into_iter().enumerate() {
        let operations = batch
            .ops
            .iter()
            .map(|op| Operation { kind: op.kind, payload: op.payload.clone(), index: op.index }.into_object());
        let operations = array(ctx, operations.collect::<Result<Vec<_>>>()?)?;
        saved.set(index, object!(ctx; "type" => batch.kind.command(), "ops" => operations, "bytes" => batch.bytes))?;
    }
    bulk.set("_batches", saved)?;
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
    let bulk = push(finder.get("_bulk")?, Kind::parse(&kind)?, payload)?;
    finder.set("_selector", Value::new_undefined(finder.ctx().clone()))?;
    Ok(bulk)
}

fn finder_update<'js>(finder: Object<'js>, update: Value<'js>, method: &str) -> Result<Object<'js>> {
    let ctx = finder.ctx();
    let replacement = method == "replaceOne";
    let argument = if replacement { "BulkFindOp.replacement" } else { "BulkFindOp.update" };
    helper_required(ctx, argument, &update)?;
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
        for key in ["code", "index", "errmsg", "op"] {
            value.set(key, err.get::<_, Value>(key)?)?;
        }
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
        })?;
    ShellClass::DriverBulkWriteResult.define(ctx, ctor)
}

fn finder_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::BulkFindOp, "Bulk Find Operation")?.manual("js-bulk");
    class.printable(|| "BulkFindOp")?;
    let proto = &class.proto;
    method(proto, "_push", 2, positional!(finder_push; 0, 1))?;
    for method_name in ["collation", "arrayFilters", "hint"] {
        method(
            proto,
            method_name,
            1,
            positional!(|This(finder): This<Object<'js>>, value: Value<'js>| {
            if method_name == "hint" {
                helper_required(finder.ctx(), "BulkFindOp.hint", &value)?;
            }
            finder.get::<_, Object>("_statement")?.set(method_name, value)?;
            Ok::<_, Error>(finder)
        }; 0),
        )?;
    }
    method(proto, "upsert", 0, |This(finder): This<Object<'js>>| {
        finder.get::<_, Object>("_statement")?.set("upsert", true)?;
        Ok::<_, Error>(finder)
    })?;
    for (method_name, limit) in [("delete", 0), ("deleteOne", 1)] {
        method(proto, method_name, 0, move |This(finder): This<Object<'js>>| {
            let selector: Value = finder.get("_selector")?;
            if selector.is_undefined() {
                return Err(errors::argument(finder.ctx(), "Selector must be a valid JavaScript object"));
            }
            let payload = object!(finder.ctx(); "q" => selector, "limit" => limit);
            call::<Object>(&finder, "_push", ("delete", payload))
        })?;
    }
    for (alias, target) in [("remove", "delete"), ("removeOne", "deleteOne")] {
        method(proto, alias, 0, move |This(finder): This<Object<'js>>| call::<Object>(&finder, target, ()))?;
    }
    for method_name in ["replaceOne", "updateOne", "update"] {
        method(
            proto,
            method_name,
            1,
            positional!(|This(finder), update| finder_update(finder, update, method_name); 0),
        )?;
    }
    class.describe_all(FIND_METHODS);
    class.finish(2, finder).map(drop)
}

pub(in crate::collection) fn register<'js>(collection: &Object<'js>) -> Result<()> {
    let ctx = collection.ctx();
    write_error(ctx)?;
    result(ctx)?;
    finder_class(ctx)?;
    let mut class = ClassBuilder::new(ctx, ShellClass::Bulk, "Bulk Operations Builder")?.manual("js-bulk");
    class.printable(|This(bulk): This<Object<'js>>| call::<Value>(&bulk, "toJSON", ()))?;
    let proto = &class.proto;
    method(proto, "toJSON", 0, to_json)?;
    method(proto, "toString", 0, |This(bulk): This<Object<'js>>| json_string(call(&bulk, "toJSON", ())?))?;
    method(proto, "insert", 1, positional!(bulk_insert; 0))?;
    method(proto, "find", 1, positional!(bulk_find; 0))?;
    method(proto, "execute", 1, positional!(execute; 0))?;
    method(proto, "getOperations", 0, operations)?;
    class.describe_all(BULK_METHODS);
    class.finish(2, bulk_constructor)?;
    method(collection, "insertMany", 2, positional!(|This(c), docs, opts| insert_many(c, docs, opts, false); 0, 1))?;
    method(collection, "insert", 2, positional!(|This(c), docs, opts| insert_many(c, docs, opts, true); 0, 1))?;
    method(collection, "bulkWrite", 2, positional!(bulk_write; 0, 1))?;
    for (name, ordered) in [("initializeOrderedBulkOp", true), ("initializeUnorderedBulkOp", false)] {
        method(collection, name, 0, move |This(collection): This<Collection<'js>>| {
            ShellClass::Bulk.construct::<Object>(collection.ctx(), (collection.clone(), ordered))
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
