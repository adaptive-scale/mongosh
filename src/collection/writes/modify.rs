//! Find-and-modify option normalization and command construction.

use rquickjs::{
    function::{Rest, This},
    Object, Result, Value,
};

use crate::js::{argument, assign, call, method, object, pick, truthy};

use super::{
    atomic, check_update, get, invalid, name, omit_empty_hint, or_object, reject_operation_session,
    replacement_document, require_document, required, run_write, run_write_explain, string_equals, CommandMode,
};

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
    collection: &Object<'js>,
    query: Value<'js>,
    body: Object<'js>,
    options: Value<'js>,
    mode: CommandMode,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&query)?;
    let fields: &[&str] = if mode == CommandMode::Explain {
        &["sort", "upsert", "arrayFilters", "collation", "hint", "let"]
    } else {
        &[
            "sort",
            "upsert",
            "arrayFilters",
            "collation",
            "hint",
            "maxTimeMS",
            "bypassDocumentValidation",
            "let",
            "comment",
        ]
    };
    let wire_options = pick(ctx, options.clone(), fields)?;
    omit_empty_hint(&wire_options)?;
    if !crate::command::accepts_read_option("collation", &wire_options.get("collation")?) {
        wire_options.remove("collation")?;
    }
    let command = assign(
        ctx,
        (object!(ctx; "findAndModify" => name(collection)?, "query" => or_object(ctx, query)?), body, wire_options),
    )?;
    // Explain historically appends the flags after fields and sort.
    if mode == CommandMode::Execute {
        set_modify_flags(&command)?;
    }
    let mut fields: Value = get(&options, "projection")?;
    if fields.is_undefined() && mode == CommandMode::Execute {
        fields = get(&options, "fields")?;
    }
    if !fields.is_undefined() {
        command.set("fields", fields)?;
    }
    let sort: Value = command.get("sort")?;
    if !sort.is_undefined() {
        command.set("sort", crate::cursor::sort_document(sort, None)?)?;
    }
    if mode == CommandMode::Explain {
        set_modify_flags(&command)?;
    }
    Ok(command)
}

fn set_modify_flags(command: &Object<'_>) -> Result<()> {
    for key in ["remove", "upsert", "new"] {
        if command.get::<_, Value>(key)?.is_undefined() {
            command.set(key, false)?;
        }
    }
    Ok(())
}

fn modify<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    body: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let command = modify_command(&collection, query, body.get()?, options.clone(), CommandMode::Execute)?;
    let command: Object = call(&collection, "_withWriteConcern", (command, options.clone()))?;
    let explicit: Value = get(&options, "writeConcern")?;
    if truthy(&explicit)?
        && !command.contains_key("writeConcern")?
        && !call::<bool>(&super::database(&collection)?, "_inTransaction", ())?
    {
        // Keep malformed explicit concerns visible to server validation.
        command.set("writeConcern", explicit)?;
    }
    let acknowledged = super::concern_acknowledged(&command.get("writeConcern")?)?;
    let reply: Object = run_write(&collection, command)?;
    crate::errors::check_single_write(&reply)?;
    if acknowledged {
        reply.get("value")
    } else {
        Ok(Value::new_undefined(ctx.clone()))
    }
}

fn explain_modify<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    body: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let explain = get(&options, "explain")?;
    let plan = run_write_explain(&collection, explain, || {
        modify_command(&collection, query, body.get()?, options, CommandMode::Explain)
    })?;
    Ok(plan.unwrap_or_else(|| Value::new_undefined(ctx.clone())))
}

fn modify_method<'js>(
    collection: Object<'js>,
    filter: Value<'js>,
    update: Option<Value<'js>>,
    options: Value<'js>,
    method: &str,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let replacement = method == "findOneAndReplace";
    required(ctx, method, std::slice::from_ref(&filter), 1)?;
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
    let body = if let Some(update) = update {
        normalize_return_document(&options)?;
        object!(ctx; "update" => update, "new" => string_equals(&options.get("returnDocument")?, "after")?)
    } else {
        object!(ctx; "remove" => true)
    };
    reject_operation_session(options.as_value())?;
    let command = if crate::js::nullish(&options.get("explain")?) { "_findAndModify" } else { "_explainFindAndModify" };
    call(&collection, command, (filter, body, options))
}

fn legacy_modify<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    required(ctx, "findAndModify", std::slice::from_ref(&options), 1)?;
    let query: Value = get(&options, "query")?;
    if options.is_function() || query.is_undefined() {
        return Err(invalid(ctx, "Missing required property: \"query\""));
    }
    let reduced = assign(ctx, (Object::new(ctx.clone())?, options.clone()))?;
    reduced.remove("query")?;
    reduced.remove("update")?;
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

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "_findAndModify", 3, positional!(modify; 0, 1, 2))?;
    method(proto, "_explainFindAndModify", 3, positional!(explain_modify; 0, 1, 2))?;
    method(
        proto,
        "findOneAndDelete",
        2,
        positional!(|This(collection), filter, options| modify_method(collection, filter, None, options, "findOneAndDelete"); 0, 1),
    )?;
    for method_name in ["findOneAndReplace", "findOneAndUpdate"] {
        method(
            proto,
            method_name,
            3,
            positional!(|This(collection), filter, update, options| modify_method(collection, filter, Some(update), options, method_name); 0, 1, 2),
        )?;
    }
    method(proto, "findAndModify", 1, positional!(legacy_modify; 0)).map(drop)
}
