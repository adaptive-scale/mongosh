use rquickjs::Atom;

use super::*;

pub(super) fn write_concern<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    if call(&database(&collection)?, "_inTransaction", ())? {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    let explicit: Value = get(&options, "writeConcern")?;
    let concern = if explicit.is_undefined() { mongo(&collection)?.get("_writeConcern")? } else { explicit };
    let Some(concern) = concern.as_object().filter(|_| !concern.is_function()) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    let out = Object::new(ctx.clone())?;
    for (wire, alias) in [("w", "w"), ("wtimeout", "wtimeoutMS"), ("j", "journal"), ("fsync", "fsync")] {
        let mut value: Value = concern.get(alias)?;
        if crate::js::nullish(&value) && wire != alias {
            value = concern.get(wire)?;
        }
        if !crate::js::nullish(&value) {
            out.set(wire, value)?;
        }
    }
    Ok(if out.is_empty() { Value::new_undefined(ctx.clone()) } else { out.into_value() })
}

fn with_concern<'js>(
    This(collection): This<Object<'js>>,
    command: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let command: Object = command.get()?;
    let concern: Value = call(&collection, "_writeConcern", (options,))?;
    if !concern.is_undefined() {
        command.set("writeConcern", concern)?;
    }
    Ok(command)
}

pub(super) fn concern_acknowledged(concern: &Value<'_>) -> Result<bool> {
    Ok(get::<Value>(concern, "w")?.as_number() != Some(0.0))
}

fn acknowledged<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<bool> {
    concern_acknowledged(&call(&collection, "_writeConcern", (options,))?)
}

fn single_write_error(reply: &Object<'_>) -> Result<()> {
    let ctx = reply.ctx();
    let errors: Value = reply.get("writeErrors")?;
    if let Some(errors) = errors.as_array().filter(|errors| !errors.is_empty()) {
        let first: Object = errors.get(0)?;
        return Err(throw(ctx, "MongoServerError", (first.get::<_, Value>("errmsg")?, first)));
    }
    let concern: Value = reply.get("writeConcernError")?;
    if truthy(&concern)? {
        let details = assign(ctx, (Object::new(ctx.clone())?, reply.clone(), concern.clone()))?;
        let error =
            crate::errors::construct(ctx, "MongoWriteConcernError", (get::<Value>(&concern, "errmsg")?, details))?;
        error.set("result", reply.clone())?;
        return Err(ctx.throw(error.into_value()));
    }
    Ok(())
}

pub(super) fn atomic(update: &Value<'_>) -> Result<bool> {
    if let Some(pipeline) = update.as_array() {
        for stage in pipeline.iter::<Value>() {
            let stage = stage?;
            if crate::js::nullish(&stage) {
                return Err(Exception::throw_type(update.ctx(), "Cannot convert undefined or null to object"));
            }
            if atomic_document(&stage)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    atomic_document(update)
}

fn atomic_document(update: &Value<'_>) -> Result<bool> {
    let Some(update) = update.as_object().filter(|_| !update.is_function()) else { return Ok(false) };
    Ok(update.keys::<String>().next().transpose()?.is_some_and(|key| key.starts_with('$')))
}

pub(super) fn check_update(update: &Value<'_>, replacement: bool) -> Result<()> {
    if atomic(update)? == replacement {
        let message = if replacement {
            "Replacement document must not contain atomic operators"
        } else {
            "Update document requires atomic operators"
        };
        return Err(argument_error(update.ctx(), message));
    }
    Ok(())
}

pub(super) fn ensure_id<'js>(doc: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = doc.as_object().filter(|_| !doc.is_array() && !doc.is_function()) {
        if object.get::<_, Value>("_id")?.is_undefined() {
            let bson: Object = msh(doc.ctx()).get("bson")?;
            object.set("_id", bson.get::<_, Constructor>("ObjectId")?.construct::<_, Object>(())?)?;
        }
    }
    Ok(doc)
}

pub(super) fn copy_with_id<'js>(doc: Value<'js>) -> Result<Value<'js>> {
    let ctx = doc.ctx().clone();
    let copy = if let Some(text) = doc.as_string() {
        // Object spread indexes strings by UTF-16 code unit. BSON encodes
        // isolated surrogate halves as the UTF-8 replacement character.
        let copy = Object::new(ctx.clone())?;
        for (index, unit) in crate::shell_core::code_units(text.clone())?.into_iter().enumerate() {
            let value = char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER);
            copy.prop(index as u32, Property::from(value.to_string()).writable().enumerable().configurable())?;
        }
        copy
    } else {
        let source: Object = ctx.globals().get::<_, Function>("Object")?.call((doc,))?;
        without(&source, &[])?
    };
    ensure_id(copy.into_value())
}

fn insert_one<'js>(This(collection): This<Object<'js>>, doc: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    required(ctx, "insertOne", std::slice::from_ref(&doc), 1)?;
    let doc = copy_with_id(doc)?;
    if let Some(options) = options.as_object() {
        // A shell session must come from the collection's database. Silently
        // dropping a session option could send this insert outside its transaction.
        let session = Atom::from_str(ctx.clone(), "session")?;
        for key in options.keys::<Atom>() {
            let key = key?;
            if key == session && !crate::js::nullish(&options.get(key)?) {
                return Err(Exception::throw_type(ctx, "o?.inTransaction is not a function"));
            }
        }
    }
    let command = assign(
        ctx,
        (
            object!(ctx; "insert" => name(&collection)?, "documents" => array(ctx, [doc.clone()])?, "ordered" => true),
            pick(ctx, options.clone(), &["bypassDocumentValidation", "comment"])?,
        ),
    )?;
    single_write_error(&run_write(&collection, call(&collection, "_withWriteConcern", (command, options.clone()))?)?)?;
    construct(
        ctx,
        "InsertOneResult",
        (call::<bool>(&collection, "_acknowledged", (options,))?, get::<Value>(&doc, "_id")?),
    )
}

pub(super) fn update_statement_options<'js>(ctx: &Ctx<'js>, options: Value<'js>, multi: bool) -> Result<Object<'js>> {
    let fields: &[&str] = if multi {
        &["upsert", "arrayFilters", "collation", "hint"]
    } else {
        &["upsert", "arrayFilters", "collation", "hint", "sort"]
    };
    let options = pick(ctx, options, fields)?;
    omit_empty_hint(&options)?;
    Ok(options)
}

fn omit_empty_hint(options: &Object<'_>) -> Result<()> {
    if !truthy(&options.get("hint")?)? {
        options.remove("hint")?;
    }
    Ok(())
}

pub(super) fn update_statement<'js>(
    This(collection): This<Object<'js>>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
    multi: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let multi = truthy(&multi)?;
    let command =
        assign(ctx, (object!(ctx; "q" => filter, "u" => update), update_statement_options(ctx, options, multi)?))?;
    if multi {
        command.set("multi", true)?;
    }
    Ok(command)
}

fn update<'js>(
    This(collection): This<Object<'js>>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
    multi: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&filter)?;
    let statement: Object = call(&collection, "_updateStatement", (filter, update, options.clone(), multi))?;
    let command_options = pick(ctx, options.clone(), &["bypassDocumentValidation", "let", "comment", "maxTimeMS"])?;
    if !command_options.get::<_, Value>("maxTimeMS")?.is_number() {
        command_options.remove("maxTimeMS")?;
    }
    let command = assign(
        ctx,
        (
            object!(ctx; "update" => name(&collection)?, "updates" => array(ctx, [statement])?, "ordered" => true),
            command_options,
        ),
    )?;
    let explain: Value = get(&options, "explain")?;
    if !crate::js::nullish(&explain) {
        command.set("ordered", get::<Value>(&options, "ordered")?.as_bool() != Some(false))?;
        let show_plan = truthy(&explain)?;
        let verbosity = command_explain_verbosity(explain)?;
        let plan: Object = run(&collection, object!(ctx; "explain" => command, "verbosity" => verbosity), false)?;
        if show_plan {
            return Ok(plan);
        }
        let undefined = Value::new_undefined(ctx.clone());
        return Ok(
            object!(ctx; "acknowledged" => false, "insertedId" => undefined.clone(), "matchedCount" => undefined.clone(),
            "modifiedCount" => undefined.clone(), "upsertedCount" => undefined),
        );
    }
    let reply: Object = run_write(&collection, call(&collection, "_withWriteConcern", (command, options.clone()))?)?;
    single_write_error(&reply)?;
    let upserted: Value = reply.get("upserted")?;
    let count = upserted.as_array().map_or(0, Array::len);
    let id = match upserted.as_array().filter(|array| !array.is_empty()) {
        Some(upserted) => upserted.get::<Object>(0)?.get("_id")?,
        None => Value::new_null(ctx.clone()),
    };
    construct(
        ctx,
        "UpdateResult",
        (
            call::<bool>(&collection, "_acknowledged", (options,))?,
            to_number(reply.get("n")?)? - count as f64,
            to_number(reply.get("nModified")?)?,
            count,
            id,
        ),
    )
}

fn replacement_document<'js>(value: Value<'js>, method: &str) -> Result<Value<'js>> {
    if value.is_undefined() {
        return Ok(Object::new(value.ctx().clone())?.into_value());
    }
    let message = if method == "replaceOne" {
        "Document must be a valid JavaScript object"
    } else {
        "Argument \"replacement\" must be an object"
    };
    require_document(&value, message)?;
    Ok(value)
}

fn update_method<'js>(
    collection: Object<'js>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
    method: &str,
) -> Result<Value<'js>> {
    let replacement = method == "replaceOne";
    required(collection.ctx(), method, std::slice::from_ref(&filter), 1)?;
    require_document(&filter, "Selector must be a valid JavaScript object")?;
    let update = if replacement {
        replacement_document(update, method)?
    } else {
        if !update.is_undefined() {
            require_document(&update, "Document must be a valid JavaScript object")?;
        }
        update
    };
    check_update(&update, replacement)?;
    if replacement && !crate::js::nullish(&get(&options, "explain")?) {
        return Err(argument_error(collection.ctx(), "Option \"explain\" is not supported on this command"));
    }
    call(&collection, "_update", (filter, update, options, method == "updateMany"))
}

fn legacy_update<'js>(
    This(collection): This<Object<'js>>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    internal::<()>(
        ctx,
        "deprecated",
        ("Collection.update() is deprecated. Use updateOne, updateMany, or bulkWrite.",),
    )?;
    required(ctx, "update", &[filter.clone(), update.clone()], 2)?;
    let options = or_object(ctx, options)?;
    let method = if truthy(&get(&options, "multi")?)? { "updateMany" } else { "updateOne" };
    call(&collection, method, (filter, update, options))
}

pub(super) fn delete_statement<'js>(filter: Value<'js>, options: Value<'js>, limit: Value<'js>) -> Result<Object<'js>> {
    let ctx = filter.ctx().clone();
    let statement = Object::new(ctx.clone())?;
    if !crate::js::nullish(&filter) {
        statement.set("q", filter)?;
    }
    statement.set("limit", limit)?;
    let options = pick(&ctx, options, &["collation", "hint"])?;
    omit_empty_hint(&options)?;
    assign(&ctx, (statement, options))
}

fn delete<'js>(
    This(collection): This<Object<'js>>,
    filter: Value<'js>,
    options: Value<'js>,
    limit: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&filter)?;
    let statement = delete_statement(filter, options.clone(), limit)?;
    let command = assign(
        ctx,
        (
            object!(ctx; "delete" => name(&collection)?, "deletes" => array(ctx, [statement])?, "ordered" => true),
            pick(ctx, options.clone(), &["let", "comment", "maxTimeMS"])?,
        ),
    )?;
    let reply: Object = run_write(&collection, call(&collection, "_withWriteConcern", (command, options.clone()))?)?;
    single_write_error(&reply)?;
    construct(
        ctx,
        "DeleteResult",
        (call::<bool>(&collection, "_acknowledged", (options,))?, to_number(reply.get("n")?)?),
    )
}

fn explain_delete<'js>(
    This(collection): This<Object<'js>>,
    filter: Value<'js>,
    options: Value<'js>,
    limit: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let explain: Value = get(&options, "explain")?;
    let show_plan = truthy(&explain)?;
    let verbosity = command_explain_verbosity(explain)?;
    let command = assign(
        ctx,
        (
            object!(ctx; "delete" => name(&collection)?, "deletes" => array(ctx, [delete_statement(filter, options.clone(), limit)?])?,
            "ordered" => get::<Value>(&options, "ordered")?.as_bool() != Some(false)),
            pick(ctx, options, &["let", "comment", "maxTimeMS"])?,
        ),
    )?;
    let plan: Object = run(&collection, object!(ctx; "explain" => command, "verbosity" => verbosity), false)?;
    if show_plan {
        Ok(plan)
    } else {
        Ok(object!(ctx; "acknowledged" => false, "deletedCount" => Value::new_undefined(ctx.clone())))
    }
}

fn delete_method<'js>(
    collection: Object<'js>,
    filter: Value<'js>,
    options: Value<'js>,
    limit: i32,
) -> Result<Value<'js>> {
    let method = if limit == 0 { "deleteMany" } else { "deleteOne" };
    required(collection.ctx(), method, std::slice::from_ref(&filter), 1)?;
    let command = if crate::js::nullish(&get(&options, "explain")?) { "_delete" } else { "_explainDelete" };
    call(&collection, command, (filter, options, limit))
}

pub(super) fn remove_options<'js>(options: Value<'js>) -> Result<Value<'js>> {
    let ctx = options.ctx().clone();
    if options.is_bool() {
        Ok(object!(&ctx; "justOne" => options).into_value())
    } else {
        or_object(&ctx, options)
    }
}

fn remove<'js>(This(collection): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    internal::<()>(
        ctx,
        "deprecated",
        ("Collection.remove() is deprecated. Use deleteOne, deleteMany, findOneAndDelete, or bulkWrite.",),
    )?;
    required(ctx, "remove", std::slice::from_ref(&query), 1)?;
    let options = remove_options(options)?;
    let method = if truthy(&get(&options, "justOne")?)? { "deleteOne" } else { "deleteMany" };
    call(&collection, method, (query, options))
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
    collection: &Object<'js>,
    query: Value<'js>,
    body: Object<'js>,
    options: Value<'js>,
    explained: bool,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&query)?;
    let fields: &[&str] = if explained {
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
    let options = pick(ctx, options, fields)?;
    omit_empty_hint(&options)?;
    if !crate::cursor::read_command_option("collation", &options.get("collation")?) {
        options.remove("collation")?;
    }
    assign(ctx, (object!(ctx; "findAndModify" => name(collection)?, "query" => or_object(ctx, query)?), body, options))
}

fn modify<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    body: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let command = modify_command(&collection, query, body.get()?, options.clone(), false)?;
    for key in ["remove", "upsert", "new"] {
        if command.get::<_, Value>(key)?.is_undefined() {
            command.set(key, false)?;
        }
    }
    let mut fields: Value = get(&options, "projection")?;
    if fields.is_undefined() {
        fields = get(&options, "fields")?;
    }
    if !fields.is_undefined() {
        command.set("fields", fields)?;
    }
    let sort: Value = command.get("sort")?;
    if !sort.is_undefined() {
        command.set("sort", crate::cursor::format_sort(ctx.clone(), Rest(vec![sort]))?)?;
    }
    let reply: Object = run_write(&collection, call(&collection, "_withWriteConcern", (command, options))?)?;
    single_write_error(&reply)?;
    let value: Value = reply.get("value")?;
    Ok(if value.is_undefined() { Value::new_null(ctx.clone()) } else { value })
}

fn explain_modify<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    body: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let explain: Value = get(&options, "explain")?;
    let show_plan = truthy(&explain)?;
    let verbosity = command_explain_verbosity(explain)?;
    let command = modify_command(&collection, query, body.get()?, options.clone(), true)?;
    let fields: Value = get(&options, "projection")?;
    if !fields.is_undefined() {
        command.set("fields", fields)?;
    }
    let sort: Value = command.get("sort")?;
    if !sort.is_undefined() {
        command.set("sort", crate::cursor::format_sort(ctx.clone(), Rest(vec![sort]))?)?;
    }
    for key in ["remove", "upsert", "new"] {
        if command.get::<_, Value>(key)?.is_undefined() {
            command.set(key, false)?;
        }
    }
    let plan = run(&collection, object!(ctx; "explain" => command, "verbosity" => verbosity), false)?;
    if show_plan {
        Ok(plan)
    } else {
        Ok(Value::new_undefined(ctx.clone()))
    }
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
    let options = assign(ctx, (Object::new(ctx.clone())?, options))?;
    let body = if let Some(update) = update {
        normalize_return_document(&options)?;
        object!(ctx; "update" => update, "new" => string_equals(&options.get("returnDocument")?, "after")?)
    } else {
        object!(ctx; "remove" => true)
    };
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

fn result_class<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    keys: &'static [&'static str],
    indices: &'static [usize],
    length: usize,
) -> Result<()> {
    let ctor = class(Object::new(ctx.clone())?, name, length, move |ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>| {
        let result = Object::new(ctx.clone())?;
        for (&key, &index) in keys.iter().zip(indices) {
            result.set(key, argument(&ctx, &args, index))?;
        }
        Ok::<_, Error>(result)
    })?;
    describe(&ctor, name, None, &[], true)?;
    msh(ctx).set(name, ctor)
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    let ctx = proto.ctx();
    result_class(ctx, "InsertOneResult", &["acknowledged", "insertedId"], &[0, 1], 2)?;
    result_class(ctx, "InsertManyResult", &["acknowledged", "insertedIds"], &[0, 1], 2)?;
    result_class(
        ctx,
        "UpdateResult",
        &["acknowledged", "insertedId", "matchedCount", "modifiedCount", "upsertedCount"],
        &[0, 4, 1, 2, 3],
        5,
    )?;
    result_class(ctx, "DeleteResult", &["acknowledged", "deletedCount"], &[0, 1], 2)?;
    method(proto, "_writeConcern", 1, positional!(write_concern; 0))?;
    method(proto, "_withWriteConcern", 2, positional!(with_concern; 0, 1))?;
    method(proto, "_acknowledged", 1, positional!(acknowledged; 0))?;
    method(proto, "insertOne", 2, positional!(insert_one; 0, 1))?;
    method(proto, "_updateStatement", 4, positional!(update_statement; 0, 1, 2, 3))?;
    method(proto, "_update", 4, positional!(update; 0, 1, 2, 3))?;
    for method_name in ["updateOne", "updateMany", "replaceOne"] {
        method(
            proto,
            method_name,
            3,
            positional!(|This(collection), filter, update, options| update_method(collection, filter, update, options, method_name); 0, 1, 2),
        )?;
    }
    method(proto, "update", 3, positional!(legacy_update; 0, 1, 2))?;
    method(proto, "_delete", 3, positional!(delete; 0, 1, 2))?;
    method(proto, "_explainDelete", 3, positional!(explain_delete; 0, 1, 2))?;
    method(
        proto,
        "deleteOne",
        2,
        positional!(|This(collection), filter, options| delete_method(collection, filter, options, 1); 0, 1),
    )?;
    method(
        proto,
        "deleteMany",
        2,
        positional!(|This(collection), filter, options| delete_method(collection, filter, options, 0); 0, 1),
    )?;
    method(proto, "remove", 2, positional!(remove; 0, 1))?;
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
