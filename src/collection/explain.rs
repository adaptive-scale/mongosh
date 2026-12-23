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
        assign, call, hidden as hide, method, nullish, object, object_or_empty as or_object, property as get, truthy,
        without, Param, ShellSymbol,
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

pub(super) fn register<'js>(collection: &Object<'js>) -> Result<()> {
    let ctx = collection.ctx();
    cursor_class(ctx)?;
    let mut class =
        ClassBuilder::new(ctx, ShellClass::Explainable, "Explainable Class")?.manual("db.collection.explain");
    class.printable(|This(explain): This<Object<'js>>| {
        let collection = owner(&explain)?;
        let name: String = call(&collection, "getFullName", ())?;
        Ok::<_, Error>(format!("Explainable({name})"))
    })?;
    let proto = &class.proto;
    method(proto, "_explain", 1, explain_command)?;
    method(proto, "getCollection", 0, |This(explain): This<Object<'js>>| owner(&explain))?;
    method(proto, "getVerbosity", 0, |This(explain): This<Object<'js>>| verbosity(&explain))?;
    method(proto, "setVerbosity", 1, move |This(explain): This<Object<'js>>, Param(value): Param<'js>| {
        explain.set("_verbosity", explain_verbosity_value(value)?)
    })?;
    method(proto, "find", 3, find)?;
    method(proto, "aggregate", 0, aggregate)?;
    method(proto, "count", 2, count)?;
    method(proto, "distinct", 3, distinct)?;
    method(proto, "findAndModify", 1, move |This(e): This<Object<'js>>, Param(opts): Param<'js>| {
        let collection = owner(&e)?;
        call::<Value>(&collection, "findAndModify", (modify_options(&e, opts)?,))
    })?;
    method(
        proto,
        "findOneAndDelete",
        2,
        move |This(e): This<Object<'js>>, Param(filter): Param<'js>, Param(opts): Param<'js>| {
            let collection = owner(&e)?;
            call::<Value>(&collection, "findOneAndDelete", (filter, modify_options(&e, opts)?))
        },
    )?;
    for key in ["findOneAndReplace", "findOneAndUpdate"] {
        method(
            proto,
            key,
            3,
            move |This(e): This<Object<'js>>,
                  Param(filter): Param<'js>,
                  Param(update): Param<'js>,
                  Param(opts): Param<'js>| {
                let collection = owner(&e)?;
                call::<Value>(&collection, key, (filter, update, modify_options(&e, opts)?))
            },
        )?;
    }
    method(proto, "remove", 2, remove)?;
    method(proto, "update", 3, update)?;
    method(proto, "mapReduce", 3, map_reduce)?;
    class.describe_all(METHODS);
    class.finish(
        3,
        |ctx: Ctx<'js>, mongo: Value<'js>, collection: Value<'js>, verbosity: Value<'js>| -> Result<Object<'js>> {
            let explain = Object::new(ctx)?;
            hide(&explain, "_mongo", mongo)?;
            hide(&explain, "_collection", collection)?;
            hide(&explain, "_verbosity", verbosity)?;
            Ok(explain)
        },
    )?;
    method(collection, "explain", 1, explain).map(drop)
}

const METHODS: &[(&str, &str)] = &[
    ("getCollection", "Returns the collection being explained."),
    ("getVerbosity", "Returns the current explain verbosity."),
    ("setVerbosity", "Sets the explain verbosity: queryPlanner, executionStats or allPlansExecution."),
    ("find", "Explains a find. Cursor modifiers such as sort() and limit() can be chained."),
    ("aggregate", "Explains an aggregation pipeline."),
    ("count", "Explains a count."),
    ("distinct", "Explains a distinct."),
    ("findAndModify", "Explains a findAndModify."),
    ("findOneAndDelete", "Explains a findOneAndDelete."),
    ("findOneAndReplace", "Explains a findOneAndReplace."),
    ("findOneAndUpdate", "Explains a findOneAndUpdate."),
    ("remove", "Explains a delete."),
    ("update", "Explains an update."),
    ("mapReduce", "Explains a map-reduce job."),
];
