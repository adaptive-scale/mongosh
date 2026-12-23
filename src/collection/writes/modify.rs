//! Find-and-modify option normalization and command construction.

use rquickjs::{function::This, Object, Result, Value};

use super::{
    acknowledged, atomic, check_update, get, invalid, or_object, replacement_document, require_document, run_write,
    run_write_explain,
};
use crate::{
    class_builder::ClassBuilder,
    collection::string_equals,
    command::{session_of, wire_fields, write_concern, Accept, Fields, OperationOptions},
    errors::required,
    handles::Collection,
    js::{assign, call, nullish, object, set_defined, truthy, Param},
};

const FIELDS: &Fields = &[
    ("maxTimeMS", Accept::Truthy),
    ("let", Accept::Truthy),
    ("comment", Accept::Defined),
    ("collation", Accept::Object),
    ("hint", Accept::Truthy),
];

/// What a find-and-modify does with the document it finds.
enum Change<'js> {
    Remove,
    Replace(Value<'js>),
    Update(Value<'js>),
}

fn normalize_return_document(options: &Object<'_>) -> Result<()> {
    if options.contains_key("returnDocument")? {
        let value: Value = options.get("returnDocument")?;
        if !string_equals(&value, "before")? && !string_equals(&value, "after")? {
            return Err(invalid(options.ctx(), "returnDocument needs to be either 'before' or 'after'"));
        }
    } else {
        let mut after = false;
        for (field, invert) in [("returnOriginal", true), ("returnNewDocument", false), ("new", false)] {
            if options.contains_key(field)? {
                after = truthy(&options.get(field)?)? != invert;
                break;
            }
        }
        options.set("returnDocument", if after { "after" } else { "before" })?;
        options.remove("new")?;
    }
    options.remove("returnOriginal")?;
    options.remove("returnNewDocument")
}

fn modify_command<'js>(
    collection: &Collection<'js>,
    query: Value<'js>,
    change: Change<'js>,
    options: &Object<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&query)?;
    let remove = matches!(change, Change::Remove);
    let after = !remove && string_equals(&options.get("returnDocument")?, "after")?;
    let upsert = !remove && options.get::<_, Value>("upsert")?.as_bool() == Some(true);
    let command = object!(ctx; "findAndModify" => collection.name(), "query" => or_object(ctx, query)?,
        "remove" => remove, "new" => after, "upsert" => upsert);
    set_defined(&command, "sort", crate::cursor::sort_document(options.get("sort")?, None)?)?;
    let projection: Value = options.get("projection")?;
    if truthy(&projection)? {
        command.set("fields", projection)?;
    }
    let command = assign(ctx, (command, wire_fields(ctx, options.as_value(), FIELDS)?))?;
    let (document, fields): (_, &Fields) = match change {
        Change::Remove => return Ok(command),
        Change::Replace(document) => (document, &[("bypassDocumentValidation", Accept::True)]),
        Change::Update(document) => {
            (document, &[("bypassDocumentValidation", Accept::True), ("arrayFilters", Accept::Truthy)])
        }
    };
    command.set("update", document)?;
    assign(ctx, (command, wire_fields(ctx, options.as_value(), fields)?))
}

fn modify<'js>(
    collection: &Collection<'js>,
    query: Value<'js>,
    change: Change<'js>,
    options: &Object<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let resolved = OperationOptions::resolve(options.as_value())?;
    let explain: Value = options.get("explain")?;
    if !nullish(&explain) {
        let plan = run_write_explain(collection, explain, || modify_command(collection, query, change, options))?;
        return Ok(plan.unwrap_or_else(|| Value::new_undefined(ctx.clone())));
    }
    let command = modify_command(collection, query, change, options)?;
    let database = collection.database();
    let concern = write_concern(&database, options.as_value())?;
    let explicit: Value = options.get("writeConcern")?;
    if concern.is_none() && truthy(&explicit)? && !session_of(&database)?.in_transaction {
        // Keep malformed explicit concerns visible to server validation.
        command.set("writeConcern", explicit)?;
    }
    let acknowledged = acknowledged(concern.as_ref())?;
    let reply: Object = run_write(collection, command, concern, resolved.execution)?;
    crate::errors::check_write_errors(&reply)?;
    if !acknowledged {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let value: Value = reply.get("value")?;
    let metadata = !options.contains_key("includeResultMetadata")? || truthy(&options.get("includeResultMetadata")?)?;
    if metadata {
        return Ok(value);
    }
    // mongosh takes the value field of the driver's result. Without metadata
    // that result is the document itself.
    if nullish(&value) {
        return Err(crate::errors::nullish_property(&value, "value"));
    }
    get(&value, "value")
}

fn modify_method<'js>(
    collection: Collection<'js>,
    filter: Value<'js>,
    update: Option<Value<'js>>,
    options: Value<'js>,
    method: &str,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let replacement = method == "findOneAndReplace";
    required(&format!("Collection.{method}"), &[&filter])?;
    require_document(&filter, "Argument \"filter\" must be an object")?;
    let update =
        if replacement { update.map(|value| replacement_document(value, method)).transpose()? } else { update };
    if let Some(update) = &update {
        if !replacement && !update.is_undefined() {
            require_document(update, "Argument \"update\" must be an object")?;
        }
        check_update(update, replacement)?;
    }
    if options.is_null() {
        return Err(crate::errors::nullish_property(&options, "explain"));
    }
    let options = assign(ctx, (Object::new(ctx.clone())?, options))?;
    let change = match update {
        None => Change::Remove,
        Some(update) => {
            normalize_return_document(&options)?;
            if replacement {
                Change::Replace(update)
            } else {
                Change::Update(update)
            }
        }
    };
    modify(&collection, filter, change, &options)
}

fn legacy_modify<'js>(This(collection): This<Collection<'js>>, Param(options): Param<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required("Collection.findAndModify", &[&options])?;
    let query: Value = get(&options, "query")?;
    if options.is_function() || query.is_undefined() {
        return Err(invalid(ctx, "Missing required property: \"query\""));
    }
    let reduced = assign(ctx, (Object::new(ctx.clone())?, options.clone()))?;
    reduced.remove("query")?;
    reduced.remove("update")?;
    let fields: Value = reduced.get("fields")?;
    if !fields.is_undefined() {
        if !reduced.get::<_, Value>("projection")?.is_undefined() {
            return Err(invalid(ctx, "Cannot specify both .fields and .projection for findAndModify()"));
        }
        reduced.set("projection", fields)?;
    }
    if truthy(&get(&options, "remove")?)? {
        return call(&collection, "findOneAndDelete", (query, reduced));
    }
    let update: Value = get(&options, "update")?;
    if !truthy(&update)? {
        return Err(invalid(ctx, "Must specify options.update or options.remove"));
    }
    let method = if atomic(&update)? { "findOneAndUpdate" } else { "findOneAndReplace" };
    call(&collection, method, (query, update, reduced))
}

pub(super) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "findOneAndDelete"(2) => |This(collection), Param(filter): Param<'js>, Param(options): Param<'js>| {
            modify_method(collection, filter, None, options, "findOneAndDelete")
        }, "Deletes one matching document and returns it.";
        "findOneAndReplace"(3) => |This(collection), Param(filter): Param<'js>, Param(update): Param<'js>, Param(options): Param<'js>| {
            modify_method(collection, filter, Some(update), options, "findOneAndReplace")
        }, "Replaces one matching document and returns the old or new version.";
        "findOneAndUpdate"(3) => |This(collection), Param(filter): Param<'js>, Param(update): Param<'js>, Param(options): Param<'js>| {
            modify_method(collection, filter, Some(update), options, "findOneAndUpdate")
        }, "Updates one matching document and returns the old or new version.";
        "findAndModify"(1) => legacy_modify, "Finds one document and updates, replaces or removes it, returning it.";
    }
    Ok(())
}
