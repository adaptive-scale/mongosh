//! The cross-namespace Mongo.bulkWrite() shell command.

use rquickjs::{
    function::{Rest, This},
    Array, Coerced, Object, Result, Value,
};

use super::{argument, assign, call, json_string, required, thrown, truthy};
use crate::js::object;
use crate::{bson_bindings, errors, js::strict_equal};

fn pick<'js>(model: &Object<'js>, fields: &[&str]) -> Result<Object<'js>> {
    let result = Object::new(model.ctx().clone())?;
    for field in fields {
        let value: Value = model.get(*field)?;
        if !value.is_undefined() {
            result.set(*field, value)?;
        }
    }
    Ok(result)
}

fn operation<'js>(
    model: &Object<'js>,
    index: usize,
    inserted: &Object<'js>,
    model_index: usize,
) -> Result<Object<'js>> {
    let ctx = model.ctx();
    let kind: Value = model.get("name")?;
    let name = kind.as_string().map(|name| name.to_string()).transpose()?;
    match name.as_deref() {
        Some("insertOne") => {
            let doc: Object = model.get("document")?;
            let mut id: Value = doc.get("_id")?;
            if id.is_undefined() {
                id = bson_bindings::constructor(ctx, "ObjectId")?.construct(())?;
                doc.set("_id", id.clone())?;
            }
            inserted.set(model_index as u32, id)?;
            Ok(object!(ctx; "insert" => index, "document" => doc))
        }
        Some(name @ ("updateOne" | "updateMany" | "replaceOne")) => {
            let key = if name == "replaceOne" { "replacement" } else { "update" };
            let cmd = object!(ctx; "update" => index, "filter" => model.get::<_, Value>("filter")?,
                "updateMods" => model.get::<_, Value>(key)?, "multi" => name == "updateMany");
            assign(ctx, (cmd, pick(model, &["collation", "hint", "arrayFilters", "upsert", "sort"])?))
        }
        Some(name @ ("deleteOne" | "deleteMany")) => {
            let cmd = object!(ctx; "delete" => index, "filter" => model.get::<_, Value>("filter")?, "multi" => name == "deleteMany");
            assign(ctx, (cmd, pick(model, &["collation", "hint"])?))
        }
        _ => Err(thrown(
            ctx,
            "MongoshInvalidInputError",
            format!("Unknown bulkWrite operation {}", json_string(ctx, kind)?),
        )),
    }
}

fn verbose_results<'js>(
    result: &Object<'js>,
    first: Array<'js>,
    models: &Array<'js>,
    inserted: &Object<'js>,
) -> Result<()> {
    let ctx = result.ctx();
    let inserts = Object::new(ctx.clone())?;
    let updates = Object::new(ctx.clone())?;
    let deletes = Object::new(ctx.clone())?;
    for item in first.iter::<Object>() {
        let item = item?;
        let index: u32 = item.get("idx")?;
        let model: Object = models.get(index as usize)?;
        let kind: String = model.get("name")?;
        if kind == "insertOne" {
            inserts.set(index, object!(ctx; "insertedId" => inserted.get::<_, Value>(index)?))?;
        } else if kind.starts_with("delete") {
            deletes.set(index, object!(ctx; "deletedCount" => item.get::<_, Value>("n")?))?;
        } else {
            let updated = Object::new(ctx.clone())?;
            for (field, source) in [("matchedCount", "n"), ("modifiedCount", "nModified")] {
                let count: Value = item.get(source)?;
                if !count.is_undefined() {
                    updated.set(field, count)?;
                }
            }
            let upserted: Option<Object> = item.get("upserted")?;
            if let Some(record) = &upserted {
                let id: Value = record.get("_id")?;
                if !id.is_undefined() {
                    updated.set("upsertedId", id)?;
                }
            }
            updated.set("didUpsert", upserted.is_some())?;
            updates.set(index, updated)?;
        }
    }
    result.set("insertResults", inserts)?;
    result.set("updateResults", updates)?;
    result.set("deleteResults", deletes)
}

pub fn bulk_write<'js>(This(mongo): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = mongo.ctx();
    let models: Array = required(ctx, &args, "bulkWrite")?.get()?;
    let inserted = Object::new(ctx.clone())?;
    let mut namespaces = Vec::new();
    let nsinfo = Array::new(ctx.clone())?;
    let ops = Array::new(ctx.clone())?;
    for (model_index, model) in models.iter::<Object>().enumerate() {
        let model = model?;
        let namespace: Value = model.get("namespace")?;
        let index = if let Some(existing) = namespaces.iter().position(|ns| strict_equal(ns, &namespace)) {
            existing
        } else {
            let index = namespaces.len();
            nsinfo.set(index, object!(ctx; "ns" => namespace.clone()))?;
            namespaces.push(namespace);
            index
        };
        ops.set(model_index, operation(&model, index, &inserted, model_index)?)?;
    }
    let opts = argument(ctx, &args, 1);
    let opts = if truthy(&opts)? {
        ctx.globals().get::<_, rquickjs::Function>("Object")?.call((opts,))?
    } else {
        Object::new(ctx.clone())?
    };
    let verbose = opts.get::<_, Coerced<bool>>("verboseResults")?.0;
    let ordered = opts.get::<_, Value>("ordered")?.as_bool() != Some(false);
    let cmd = object!(ctx; "bulkWrite" => 1, "ops" => ops, "nsInfo" => nsinfo, "errorsOnly" => !verbose, "ordered" => ordered);
    let cmd = assign(ctx, (cmd, pick(&opts, &["bypassDocumentValidation", "comment", "let", "writeConcern"])?))?;
    let reply: Object = call(&mongo, "_run", ("admin", cmd, Object::new(ctx.clone())?))?;
    let result = object!(ctx; "acknowledged" => true);
    for (field, source) in [
        ("insertedCount", "nInserted"),
        ("matchedCount", "nMatched"),
        ("modifiedCount", "nModified"),
        ("deletedCount", "nDeleted"),
        ("upsertedCount", "nUpserted"),
    ] {
        result.set(field, reply.get::<_, Value>(source)?)?;
    }
    let first = reply
        .get::<_, Option<Object>>("cursor")?
        .map(|cursor| cursor.get::<_, Option<Array>>("firstBatch"))
        .transpose()?
        .flatten()
        .map(Ok)
        .unwrap_or_else(|| Array::new(ctx.clone()))?;
    for item in first.iter::<Object>() {
        let item = item?;
        if item.get::<_, Value>("ok")?.as_number() == Some(0.0) {
            let error = errors::construct(ctx, "MongoServerError", (item.get::<_, Value>("errmsg")?, item))?;
            return Err(ctx.throw(error.into_value()));
        }
    }
    if verbose {
        verbose_results(&result, first, &models, &inserted)?;
    }
    Ok(result)
}
