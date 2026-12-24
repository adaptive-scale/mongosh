use rquickjs::{
    function::{Rest, This},
    Ctx, Error, Function, Object, Result, Value,
};

use super::{admin, explain_verbosity_value, reads, require_document, run, writes, CommandMode};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors,
    handles::Collection,
    js::{
        assign, call, hidden, method, nullish, object, object_or_empty as or_object, property as get, truthy, without,
        Param, ShellSymbol,
    },
};

fn owner<'js>(explain: &Object<'js>) -> Result<Collection<'js>> {
    explain.get("_collection")
}

fn verbosity<'js>(explain: &Object<'js>) -> Result<Value<'js>> {
    explain.get("_verbosity")
}

fn explain<'js>(This(collection): This<Collection<'js>>, Param(verbosity): Param<'js>) -> Result<Object<'js>> {
    ShellClass::Explainable
        .construct(collection.ctx(), (collection.mongo(), collection.clone(), explain_verbosity_value(verbosity)?))
}

fn explain_command<'js>(This(explain): This<Object<'js>>, Param(command): Param<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    run(&owner(&explain)?, object!(ctx; "explain" => command, "verbosity" => verbosity(&explain)?), true)
}

fn find<'js>(
    This(explain): This<Object<'js>>,
    Param(query): Param<'js>,
    Param(projection): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Object<'js>> {
    let ctx = explain.ctx();
    let options = reads::find_options(ctx, projection, options)?;
    ShellClass::ExplainableCursor
        .construct(ctx, (explain.get::<_, Value>("_mongo")?, owner(&explain)?, query, options, verbosity(&explain)?))
}

fn aggregate<'js>(This(explain): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    let (pipeline, options) = crate::cursor::aggregation_arguments(ctx, args)?;
    for stage in pipeline.iter::<Value>() {
        let stage = stage?;
        if nullish(&stage) {
            return Err(errors::nullish_property(&stage, "$out"));
        }
    }
    let options = without(&options, &["explain"])?;
    let collection = owner(&explain)?;
    let cursor: Object = ShellClass::AggregationCursor
        .construct(ctx, (collection.mongo(), collection.database(), collection.name(), pipeline, options))?;
    call(&cursor, "explain", (verbosity(&explain)?,))
}

fn count<'js>(
    This(explain): This<Object<'js>>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let command =
        reads::query_command(&owner(&explain)?, reads::QueryCommand::Count, query, options, CommandMode::Explain)?;
    call(&explain, "_explain", (command,))
}

fn distinct<'js>(
    This(explain): This<Object<'js>>,
    Param(key): Param<'js>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let command = reads::query_command(
        &owner(&explain)?,
        reads::QueryCommand::Distinct(key),
        query,
        options,
        CommandMode::Explain,
    )?;
    call(&explain, "_explain", (command,))
}

fn modify_options<'js>(explain: &Object<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let ctx = explain.ctx();
    assign(ctx, (Object::new(ctx.clone())?, options, object!(ctx; "explain" => verbosity(explain)?)))
}

fn remove<'js>(
    This(explain): This<Object<'js>>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    writes::check_legacy_remove(ctx, &query)?;
    let options = writes::remove_options(options)?;
    let single = truthy(&get(&options, "justOne")?)?;
    let command = writes::delete_command(&owner(&explain)?, query, &options, single)?;
    call(&explain, "_explain", (command,))
}

fn update<'js>(
    This(explain): This<Object<'js>>,
    Param(filter): Param<'js>,
    Param(update): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = explain.ctx();
    writes::check_legacy_update(ctx, &filter, &update)?;
    require_document(&filter, "Selector must be a valid JavaScript object")?;
    require_document(&update, "Document must be a valid JavaScript object")?;
    writes::check_update(&update, false)?;
    let options = or_object(ctx, options)?;
    let collection = owner(&explain)?;
    let multi = truthy(&get(&options, "multi")?)?;
    let command = writes::update_command(&collection, filter, update, &options, multi)?;
    call(&explain, "_explain", (command,))
}

fn map_reduce<'js>(
    This(explain): This<Object<'js>>,
    Param(map): Param<'js>,
    Param(reduce): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    if nullish(&options) {
        return Err(errors::nullish_property(&options, "out"));
    }
    let command = admin::map_reduce_command(&owner(&explain)?, map, reduce, options)?;
    admin::warn_map_reduce(explain.ctx());
    call(&explain, "_explain", (command,))
}

fn explained<'js>(This(cursor): This<Object<'js>>) -> Result<Value<'js>> {
    let mut result: Value = cursor.get("_explained")?;
    if result.is_null() {
        result = call(&cursor, "explain", (verbosity(&cursor)?,))?;
        cursor.set("_explained", result.clone())?;
    }
    Ok(result)
}

fn cursor_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let class = ClassBuilder::extending(ctx, ShellClass::ExplainableCursor, ShellClass::Cursor, "Explainable Cursor")?;
    class.printable(explained)?;
    method(&class.proto, "finish", 0, |This(cursor): This<Object<'js>>| {
        let key = ShellSymbol::Printable.get(cursor.ctx());
        cursor.get::<_, Function>(key)?.call::<_, Value>((This(cursor),))
    })?;
    class
        .finish(
            5,
            |ctx: Ctx<'js>,
             mongo: Value<'js>,
             owner: Value<'js>,
             filter: Value<'js>,
             options: Value<'js>,
             verbosity: Value<'js>|
             -> Result<Object<'js>> {
                let cursor: Object = ShellClass::Cursor.construct(&ctx, (mongo, owner, filter, options))?;
                cursor.set("_verbosity", verbosity)?;
                cursor.set("_explained", Value::new_null(ctx))?;
                Ok(cursor)
            },
        )
        .map(drop)
}

/// Call a method of the collection with the `explain` option.
fn explain_modify<'js>(
    explain: &Object<'js>,
    method: &str,
    mut arguments: Vec<Value<'js>>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    arguments.push(modify_options(explain, options)?.into_value());
    let collection = owner(explain)?;
    call(&collection, method, (Rest(arguments),))
}

fn explainable_class<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class =
        ClassBuilder::new(ctx, ShellClass::Explainable, "Explainable Class")?.manual("db.collection.explain");
    class.printable(|This(explain): This<Object<'js>>| {
        let collection = owner(&explain)?;
        let name: String = call(&collection, "getFullName", ())?;
        Ok::<_, Error>(format!("Explainable({name})"))
    })?;
    crate::js::methods! { in class;
        "_explain"(1) => explain_command;
        "getCollection"(0) => |This(explain): This<Object<'js>>| owner(&explain), "Returns the collection being explained.";
        "getVerbosity"(0) => |This(explain): This<Object<'js>>| verbosity(&explain), "Returns the current explain verbosity.";
        "setVerbosity"(1) => |This(explain): This<Object<'js>>, Param(value): Param<'js>| {
            explain.set("_verbosity", explain_verbosity_value(value)?)
        }, "Sets the explain verbosity: queryPlanner, executionStats or allPlansExecution.";
        "find"(3) => find, "Explains a find. Cursor modifiers such as sort() and limit() can be chained.";
        "aggregate"(0) => aggregate, "Explains an aggregation pipeline.";
        "count"(2) => count, "Explains a count.";
        "distinct"(3) => distinct, "Explains a distinct.";
        "findAndModify"(1) => |This(explain): This<Object<'js>>, Param(options): Param<'js>| {
            explain_modify(&explain, "findAndModify", vec![], options)
        }, "Explains a findAndModify.";
        "findOneAndDelete"(2) => |This(explain): This<Object<'js>>, Param(filter): Param<'js>, Param(options): Param<'js>| {
            explain_modify(&explain, "findOneAndDelete", vec![filter], options)
        }, "Explains a findOneAndDelete.";
        "findOneAndReplace"(3) => |This(explain): This<Object<'js>>, Param(filter): Param<'js>, Param(update): Param<'js>, Param(options): Param<'js>| {
            explain_modify(&explain, "findOneAndReplace", vec![filter, update], options)
        }, "Explains a findOneAndReplace.";
        "findOneAndUpdate"(3) => |This(explain): This<Object<'js>>, Param(filter): Param<'js>, Param(update): Param<'js>, Param(options): Param<'js>| {
            explain_modify(&explain, "findOneAndUpdate", vec![filter, update], options)
        }, "Explains a findOneAndUpdate.";
        "remove"(2) => remove, "Explains a delete.";
        "update"(3) => update, "Explains an update.";
        "mapReduce"(3) => map_reduce, "Explains a map-reduce job.";
    }
    class
        .finish(
            3,
            |ctx: Ctx<'js>, mongo: Value<'js>, collection: Value<'js>, verbosity: Value<'js>| -> Result<Object<'js>> {
                let explain = Object::new(ctx)?;
                hidden(&explain, "_mongo", mongo)?;
                hidden(&explain, "_collection", collection)?;
                hidden(&explain, "_verbosity", verbosity)?;
                Ok(explain)
            },
        )
        .map(drop)
}

pub(super) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    let ctx = class.proto.ctx();
    cursor_class(ctx)?;
    explainable_class(ctx)?;
    crate::js::methods! { in class;
        "explain"(1) => explain, "Returns an object whose methods explain an operation instead of running it.";
    }
    Ok(())
}
