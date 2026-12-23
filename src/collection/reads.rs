use rquickjs::{
    function::{Rest, This},
    Array, Ctx, Exception, IntoJs, Object, Result, Value,
};

use super::{run_read, text, CommandMode};
use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{wire_fields, Accept, Fields, OperationOptions},
    handles::Collection,
    js::{
        array, assign, call, nullish, object, object_or_empty as or_object, pick, property as get, truthy, typeof_name,
        without, Param,
    },
};

const COUNT_FIELDS: &Fields = &[
    ("limit", Accept::Number),
    ("skip", Accept::Number),
    ("hint", Accept::NotNull),
    ("maxTimeMS", Accept::Number),
    ("collation", Accept::Object),
    ("comment", Accept::Defined),
];
const DISTINCT_FIELDS: &Fields = &[
    ("collation", Accept::Object),
    ("maxTimeMS", Accept::Number),
    ("comment", Accept::Defined),
    ("hint", Accept::NotNull),
];
const ESTIMATE_FIELDS: &Fields =
    &[("maxTimeMS", Accept::Number), ("comment", Accept::Defined), ("collation", Accept::Object)];

pub(super) fn find_options<'js>(ctx: &Ctx<'js>, projection: Value<'js>, options: Value<'js>) -> Result<Object<'js>> {
    let projected = truthy(&projection)?;
    if options.is_null() {
        let message = if projected {
            "Cannot set properties of null (setting 'projection')"
        } else {
            "Cannot read properties of null (reading 'explain')"
        };
        return Err(Exception::throw_type(ctx, message));
    }
    if projected && !options.is_undefined() && !options.is_object() {
        let kind = typeof_name(&options);
        let text = text(options)?;
        return Err(Exception::throw_type(ctx, &format!("Cannot create property 'projection' on {kind} '{text}'")));
    }
    let opts = assign(ctx, (Object::new(ctx.clone())?, options))?;
    if projected {
        opts.set("projection", projection)?;
    }
    Ok(opts)
}

fn make_find<'js>(
    collection: &Collection<'js>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<(Object<'js>, Value<'js>)> {
    let ctx = collection.ctx();
    let opts = find_options(ctx, projection, options)?;
    let explain: Value = opts.get("explain")?;
    let cursor = ShellClass::Cursor.construct(ctx, (collection.mongo(), collection.clone(), query, opts))?;
    Ok((cursor, explain))
}

fn find<'js>(
    This(collection): This<Collection<'js>>,
    Param(query): Param<'js>,
    Param(projection): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let (cursor, explain) = make_find(&collection, query, projection, options)?;
    if truthy(&explain)? {
        return call(&cursor, "explain", (explain,));
    }
    crate::active::set_cursor(&cursor);
    Ok(cursor.into_value())
}

fn find_one<'js>(
    This(collection): This<Collection<'js>>,
    Param(query): Param<'js>,
    Param(projection): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let (cursor, _) = make_find(&collection, query, projection, options)?;
    call::<Value>(&cursor, "limit", (1,))?;
    let result = call(&cursor, "tryNext", ())?;
    call::<()>(&cursor, "close", ())?;
    Ok(result)
}

pub(super) fn aggregation_cursor<'js>(
    collection: &Collection<'js>,
    pipeline: Array<'js>,
    options: Object<'js>,
) -> Result<Object<'js>> {
    ShellClass::AggregationCursor
        .construct(collection.ctx(), (collection.mongo(), collection.database(), collection.name(), pipeline, options))
}

fn aggregate<'js>(This(collection): This<Collection<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let (pipeline, options) = crate::cursor::aggregation_arguments(ctx, args)?;
    let cursor = aggregation_cursor(&collection, pipeline, without(&options, &["explain"])?)?;
    crate::cursor::finish_aggregation(cursor, &options)
}

pub(super) enum QueryCommand<'js> {
    Count,
    Distinct(Value<'js>),
}

/// Explainable forwards its own option set without the normal read helper's
/// validation and preliminary filter walk.
pub(super) fn query_command<'js>(
    collection: &Collection<'js>,
    kind: QueryCommand<'js>,
    query: Value<'js>,
    options: Value<'js>,
    mode: CommandMode,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    if mode == CommandMode::Execute {
        crate::convert::prepare_query(&query)?;
    }
    let explain_count = matches!(kind, QueryCommand::Count) && mode == CommandMode::Explain;
    let (command, fields) = match kind {
        QueryCommand::Count => (
            object!(ctx; "count" => collection.name(), "query" => if nullish(&query) { Object::new(ctx.clone())?.into_value() } else { query }),
            COUNT_FIELDS,
        ),
        QueryCommand::Distinct(field) => (
            object!(ctx; "distinct" => collection.name(), "key" => field, "query" => or_object(ctx, query)?),
            DISTINCT_FIELDS,
        ),
    };
    let options = match mode {
        CommandMode::Execute => wire_fields(ctx, &options, fields)?,
        CommandMode::Explain if explain_count => return assign(ctx, (command, options)),
        CommandMode::Explain => pick(ctx, options, &["collation", "maxTimeMS"])?,
    };
    assign(ctx, (command, options))
}

fn count<'js>(
    This(collection): This<Collection<'js>>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    crate::warnings::deprecated(
        collection.ctx(),
        "Collection.count() is deprecated. Use countDocuments or estimatedDocumentCount.",
    );
    let resolved = OperationOptions::resolve_without_explain(&options)?;
    let command = query_command(&collection, QueryCommand::Count, query, options, CommandMode::Execute)?;
    run_read::<Object>(&collection, command, resolved)?.get("n")
}

fn count_documents<'js>(
    This(collection): This<Collection<'js>>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let query = if query.is_undefined() { Object::new(ctx.clone())?.into_value() } else { query };
    let pipeline = array(ctx, [object!(ctx; "$match" => query)])?;
    for (field, stage) in [("skip", "$skip"), ("limit", "$limit")] {
        let value: Value = get(&options, field)?;
        if value.is_number() {
            pipeline.set(pipeline.len(), object!(ctx; stage => value))?;
        }
    }
    pipeline
        .set(pipeline.len(), object!(ctx; "$group" => object!(ctx; "_id" => 1, "n" => object!(ctx; "$sum" => 1))))?;
    let explain: Value = get(&options, "explain")?;
    let options = assign(ctx, (Object::new(ctx.clone())?, options))?;
    // db.collection.aggregate() warns about this option, but the driver's count does not.
    options.remove("background")?;
    let cursor = aggregation_cursor(&collection, pipeline, without(&options, &["explain"])?)?;
    if !nullish(&explain) {
        call::<Value>(&cursor, "explain", (crate::command::command_explain_verbosity(explain)?,))?;
        return 0.into_js(ctx);
    }
    let first: Value = call(&cursor, "next", ())?;
    call::<Value>(&cursor, "close", ())?;
    // The count keeps the type that the decoding options give it.
    let count: Value = get(&first, "n")?;
    if nullish(&count) {
        0.into_js(ctx)
    } else {
        Ok(count)
    }
}

fn estimated_count<'js>(This(collection): This<Collection<'js>>, Param(options): Param<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let resolved = OperationOptions::resolve_without_explain(&options)?;
    let command = object!(ctx; "count" => collection.name());
    let command = assign(ctx, (command, wire_fields(ctx, &options, ESTIMATE_FIELDS)?))?;
    run_read::<Object>(&collection, command, resolved)?.get("n")
}

fn distinct<'js>(
    This(collection): This<Collection<'js>>,
    Param(field): Param<'js>,
    Param(query): Param<'js>,
    Param(options): Param<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let resolved = OperationOptions::resolve(&options)?;
    let explain: Value = get(&options, "explain")?;
    let command = query_command(&collection, QueryCommand::Distinct(field), query, options, CommandMode::Execute)?;
    if !nullish(&explain) {
        let verbosity = crate::command::command_explain_verbosity(explain)?;
        return run_read(&collection, object!(ctx; "explain" => command, "verbosity" => verbosity), resolved);
    }
    run_read::<Object>(&collection, command, resolved)?.get("values")
}

pub(super) fn register<'js>(class: &mut ClassBuilder<'js>) -> Result<()> {
    crate::js::methods! { in class;
        "find"(3) => find, "Returns a cursor over the documents that match a query.";
        "findOne"(3) => find_one, "Returns the first document that matches a query, or null.";
        "aggregate"(0) => aggregate, "Runs an aggregation pipeline over the collection and returns a cursor.";
        "count"(2) => count, "Deprecated. Counts documents matching a query; use countDocuments instead.";
        "countDocuments"(2) => count_documents, "Counts the documents that match a query.";
        "estimatedDocumentCount"(1) => estimated_count, "Returns a fast count of all documents from collection metadata.";
        "distinct"(3) => distinct, "Returns the distinct values of a field among matching documents.";
    }
    Ok(())
}
