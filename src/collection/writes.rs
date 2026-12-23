use rquickjs::{
    function::{Rest, This},
    object::Property,
    Array, Ctx, Error, FromJs, Function, IntoJs, Object, Result, Value,
};

use super::{array, require_document, required, run, run_write, to_number};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{wire_fields, Accept, Execution, Fields, OperationOptions},
    errors::{self, invalid},
    handles::Collection,
    js::{
        argument, assign, call, method, number::to_index, object, object_or_empty as or_object, property as get,
        truthy, without, Builtin,
    },
};

mod modify;

pub(super) const INSERT_FIELDS: &Fields = &[
    ("bypassDocumentValidation", Accept::Boolean),
    ("comment", Accept::Defined),
    ("collation", Accept::Object),
    ("maxTimeMS", Accept::Number),
];
pub(super) const UPDATE_FIELDS: &Fields = &[
    ("bypassDocumentValidation", Accept::Boolean),
    ("let", Accept::Truthy),
    ("comment", Accept::Defined),
    ("maxTimeMS", Accept::Number),
];
pub(super) const DELETE_FIELDS: &Fields =
    &[("let", Accept::Truthy), ("comment", Accept::Defined), ("maxTimeMS", Accept::Number)];
const UPDATE_STATEMENT_FIELDS: &Fields = &[
    ("upsert", Accept::Boolean),
    ("hint", Accept::Truthy),
    ("arrayFilters", Accept::Truthy),
    ("collation", Accept::Truthy),
];
const DELETE_STATEMENT_FIELDS: &Fields = &[("collation", Accept::Truthy), ("hint", Accept::Truthy)];

fn run_write_explain<'js, T: FromJs<'js>>(
    collection: &Collection<'js>,
    explain: Value<'js>,
    build: impl FnOnce() -> Result<Object<'js>>,
) -> Result<Option<T>> {
    let show_plan = truthy(&explain)?;
    let verbosity = crate::command::command_explain_verbosity(explain)?;
    // Delete and find-and-modify resolve verbosity before reading command options.
    let command = build()?;
    let plan = run(collection, object!(collection.ctx(); "explain" => command, "verbosity" => verbosity), false)?;
    Ok(show_plan.then_some(plan))
}

pub(super) fn acknowledged(concern: Option<&Object<'_>>) -> Result<bool> {
    let Some(concern) = concern else { return Ok(true) };
    Ok(concern.get::<_, Value>("w")?.as_number() != Some(0.0))
}

/// Writes are ordered unless the option says otherwise.
pub(super) fn ordered(options: &Value<'_>) -> Result<bool> {
    Ok(get::<Value>(options, "ordered")?.as_bool() != Some(false))
}

fn atomic(update: &Value<'_>) -> Result<bool> {
    crate::write_batch::has_atomic_operators(update, crate::write_batch::UpdateInput::Collection)
}

pub(super) fn check_update(update: &Value<'_>, replacement: bool) -> Result<()> {
    if atomic(update)? == replacement {
        let message = if replacement {
            "Replacement document must not contain atomic operators"
        } else {
            "Update document requires atomic operators"
        };
        return Err(errors::argument(update.ctx(), message));
    }
    Ok(())
}

pub(super) fn ensure_id<'js>(doc: Value<'js>) -> Result<Value<'js>> {
    if let Some(object) = doc.as_object().filter(|_| !doc.is_array() && !doc.is_function()) {
        crate::write_batch::assign_id(object)?;
    }
    Ok(doc)
}

pub(super) fn copy_with_id<'js>(doc: Value<'js>) -> Result<Value<'js>> {
    let ctx = doc.ctx().clone();
    let copy = if let Some(text) = doc.as_string() {
        // Object spread indexes strings by UTF-16 code unit. BSON encodes
        // isolated surrogate halves as the UTF-8 replacement character.
        let copy = Object::new(ctx.clone())?;
        for (index, unit) in crate::js::text::code_units(text.clone())?.into_iter().enumerate() {
            let value = char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER);
            copy.prop(to_index(index), Property::from(value.to_string()).writable().enumerable().configurable())?;
        }
        copy
    } else {
        let source: Object = Builtin::Object.get::<Function>(&ctx)?.call((doc,))?;
        without(&source, &[])?
    };
    ensure_id(copy.into_value())
}

fn insert_one<'js>(
    This(collection): This<Collection<'js>>,
    doc: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    required(ctx, "insertOne", std::slice::from_ref(&doc), 1)?;
    let resolved = OperationOptions::resolve_without_explain(&options)?;
    let doc = copy_with_id(doc)?;
    let documents = array(ctx, [doc.clone()])?;
    let command =
        object!(ctx; "insert" => collection.name(), "documents" => documents, "ordered" => ordered(&options)?);
    let command = assign(ctx, (command, wire_fields(ctx, &options, INSERT_FIELDS)?))?;
    let concern = crate::command::write_concern(&collection.database(), &options)?;
    let acknowledged = acknowledged(concern.as_ref())?;
    errors::check_write_errors(&run_write(&collection, command, concern, resolved.execution)?)?;
    ShellClass::InsertOneResult.construct(ctx, (acknowledged, get::<Value>(&doc, "_id")?))
}

/// The options of one update statement. Only single updates can be sorted.
pub(super) fn update_statement<'js>(
    filter: Value<'js>,
    update: Value<'js>,
    options: &Value<'js>,
    multi: bool,
) -> Result<Object<'js>> {
    let ctx = options.ctx();
    let statement = object!(ctx; "q" => filter, "u" => update);
    if multi {
        statement.set("multi", true)?;
    }
    let statement = assign(ctx, (statement, wire_fields(ctx, options, UPDATE_STATEMENT_FIELDS)?))?;
    if !multi {
        let sort = crate::cursor::sort_document(get(options, "sort")?, None)?;
        crate::js::set_defined(&statement, "sort", sort)?;
    }
    Ok(statement)
}

pub(super) fn update_command<'js>(
    collection: &Collection<'js>,
    filter: Value<'js>,
    update: Value<'js>,
    options: &Value<'js>,
    multi: bool,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    // Unlike other writes, an update sends an invalid ordered option.
    let mut ordered: Value = get(options, "ordered")?;
    if crate::js::nullish(&ordered) {
        ordered = Value::new_bool(ctx.clone(), true);
    }
    let updates = array(ctx, [update_statement(filter, update, options, multi)?])?;
    let command = object!(ctx; "update" => collection.name(), "updates" => updates, "ordered" => ordered);
    assign(ctx, (command, wire_fields(ctx, options, UPDATE_FIELDS)?))
}

fn update<'js>(
    collection: &Collection<'js>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
    multi: bool,
    execution: Execution,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&filter)?;
    let explain: Value = get(&options, "explain")?;
    let command = update_command(collection, filter, update, &options, multi)?;
    if !crate::js::nullish(&explain) {
        return match run_write_explain(collection, explain, || Ok(command))? {
            Some(plan) => Ok(plan),
            None => ShellClass::UpdateResult.construct(ctx, (false,)),
        };
    }
    let concern = crate::command::write_concern(&collection.database(), &options)?;
    let acknowledged = acknowledged(concern.as_ref())?;
    let reply: Object = run_write(collection, command, concern, execution)?;
    errors::check_write_errors(&reply)?;
    let upserted: Value = reply.get("upserted")?;
    let count = upserted.as_array().map_or(0, Array::len);
    let id = match upserted.as_array().filter(|array| !array.is_empty()) {
        Some(upserted) => upserted.get::<Object>(0)?.get("_id")?,
        None => Value::new_null(ctx.clone()),
    };
    let (matched, modified) = if acknowledged {
        let matched = to_number(reply.get("n")?)? - count as f64;
        (matched.into_js(ctx)?, to_number(reply.get("nModified")?)?.into_js(ctx)?)
    } else {
        (Value::new_undefined(ctx.clone()), Value::new_undefined(ctx.clone()))
    };
    ShellClass::UpdateResult.construct(ctx, (acknowledged, matched, modified, count, id))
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
    collection: Collection<'js>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
    method: &str,
) -> Result<Object<'js>> {
    let replacement = method == "replaceOne";
    required(collection.ctx(), method, std::slice::from_ref(&filter), 1)?;
    let resolved = if replacement {
        OperationOptions::resolve_without_explain(&options)?
    } else {
        OperationOptions::resolve(&options)?
    };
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
    self::update(&collection, filter, update, options, method == "updateMany", resolved.execution)
}

pub(super) fn check_legacy_update<'js>(ctx: &Ctx<'js>, filter: &Value<'js>, update: &Value<'js>) -> Result<()> {
    crate::warnings::deprecated(ctx, "Collection.update() is deprecated. Use updateOne, updateMany, or bulkWrite.");
    required(ctx, "update", &[filter.clone(), update.clone()], 2)
}

pub(super) fn check_legacy_remove<'js>(ctx: &Ctx<'js>, query: &Value<'js>) -> Result<()> {
    let message = "Collection.remove() is deprecated. Use deleteOne, deleteMany, findOneAndDelete, or bulkWrite.";
    crate::warnings::deprecated(ctx, message);
    required(ctx, "remove", std::slice::from_ref(query), 1)
}

fn legacy_update<'js>(
    This(collection): This<Collection<'js>>,
    filter: Value<'js>,
    update: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    check_legacy_update(ctx, &filter, &update)?;
    let options = or_object(ctx, options)?;
    let method = if truthy(&get(&options, "multi")?)? { "updateMany" } else { "updateOne" };
    call(&collection, method, (filter, update, options))
}

pub(super) fn delete_statement<'js>(
    filter: Value<'js>,
    options: &Value<'js>,
    limit: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = options.ctx();
    let statement = Object::new(ctx.clone())?;
    if !crate::js::nullish(&filter) {
        statement.set("q", filter)?;
    }
    statement.set("limit", limit)?;
    assign(ctx, (statement, wire_fields(ctx, options, DELETE_STATEMENT_FIELDS)?))
}

pub(super) fn delete_command<'js>(
    collection: &Collection<'js>,
    filter: Value<'js>,
    options: &Value<'js>,
    single: bool,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    // The driver also reads the limit of a deleteMany() from its options.
    let mut limit = Value::new_int(ctx.clone(), i32::from(single));
    if !single {
        let requested: Value = get(options, "limit")?;
        if requested.is_number() {
            limit = requested;
        }
    }
    let deletes = array(ctx, [delete_statement(filter, options, limit)?])?;
    let command = object!(ctx; "delete" => collection.name(), "deletes" => deletes, "ordered" => ordered(options)?);
    assign(ctx, (command, wire_fields(ctx, options, DELETE_FIELDS)?))
}

fn delete<'js>(
    collection: &Collection<'js>,
    filter: Value<'js>,
    options: Value<'js>,
    single: bool,
    execution: Execution,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&filter)?;
    let command = delete_command(collection, filter, &options, single)?;
    let concern = crate::command::write_concern(&collection.database(), &options)?;
    let acknowledged = acknowledged(concern.as_ref())?;
    let reply: Object = run_write(collection, command, concern, execution)?;
    errors::check_write_errors(&reply)?;
    let deleted =
        if acknowledged { to_number(reply.get("n")?)?.into_js(ctx)? } else { Value::new_undefined(ctx.clone()) };
    ShellClass::DeleteResult.construct(ctx, (acknowledged, deleted))
}

fn delete_method<'js>(
    collection: Collection<'js>,
    filter: Value<'js>,
    options: Value<'js>,
    single: bool,
) -> Result<Object<'js>> {
    let method = if single { "deleteOne" } else { "deleteMany" };
    required(collection.ctx(), method, std::slice::from_ref(&filter), 1)?;
    if options.is_null() {
        return Err(errors::nullish_property(&options, "explain"));
    }
    let resolved = OperationOptions::resolve(&options)?;
    let explain: Value = get(&options, "explain")?;
    if crate::js::nullish(&explain) {
        return delete(&collection, filter, options, single, resolved.execution);
    }
    match run_write_explain(&collection, explain, || delete_command(&collection, filter, &options, single))? {
        Some(plan) => Ok(plan),
        None => ShellClass::DeleteResult.construct(collection.ctx(), (false,)),
    }
}

pub(super) fn remove_options<'js>(options: Value<'js>) -> Result<Value<'js>> {
    let ctx = options.ctx().clone();
    if options.is_bool() {
        Ok(object!(&ctx; "justOne" => options).into_value())
    } else {
        or_object(&ctx, options)
    }
}

fn remove<'js>(This(collection): This<Collection<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    check_legacy_remove(ctx, &query)?;
    let options = remove_options(options)?;
    let method = if truthy(&get(&options, "justOne")?)? { "deleteOne" } else { "deleteMany" };
    call(&collection, method, (query, options))
}

fn result_class<'js>(
    ctx: &Ctx<'js>,
    kind: ShellClass,
    keys: &'static [&'static str],
    indices: &'static [usize],
    length: usize,
) -> Result<()> {
    ClassBuilder::new(ctx, kind, kind.name())?
        .plain()
        .finish(length, move |ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>| {
            let result = Object::new(ctx.clone())?;
            for (&key, &index) in keys.iter().zip(indices) {
                result.set(key, argument(&ctx, &args, index))?;
            }
            Ok::<_, Error>(result)
        })
        .map(drop)
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    let ctx = proto.ctx();
    result_class(ctx, ShellClass::InsertOneResult, &["acknowledged", "insertedId"], &[0, 1], 2)?;
    result_class(ctx, ShellClass::InsertManyResult, &["acknowledged", "insertedIds"], &[0, 1], 2)?;
    result_class(
        ctx,
        ShellClass::UpdateResult,
        &["acknowledged", "insertedId", "matchedCount", "modifiedCount", "upsertedCount"],
        &[0, 4, 1, 2, 3],
        5,
    )?;
    result_class(ctx, ShellClass::DeleteResult, &["acknowledged", "deletedCount"], &[0, 1], 2)?;
    method(proto, "insertOne", 2, positional!(insert_one; 0, 1))?;
    for method_name in ["updateOne", "updateMany", "replaceOne"] {
        method(
            proto,
            method_name,
            3,
            positional!(|This(collection), filter, update, options| update_method(collection, filter, update, options, method_name); 0, 1, 2),
        )?;
    }
    method(proto, "update", 3, positional!(legacy_update; 0, 1, 2))?;
    method(
        proto,
        "deleteOne",
        2,
        positional!(|This(collection), filter, options| delete_method(collection, filter, options, true); 0, 1),
    )?;
    method(
        proto,
        "deleteMany",
        2,
        positional!(|This(collection), filter, options| delete_method(collection, filter, options, false); 0, 1),
    )?;
    method(proto, "remove", 2, positional!(remove; 0, 1))?;
    modify::register(proto)
}
