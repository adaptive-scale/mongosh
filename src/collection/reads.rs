use super::*;

fn read_options<'js>(ctx: &Ctx<'js>, options: Value<'js>, fields: &[&str]) -> Result<Object<'js>> {
    let options = pick(ctx, options, fields)?;
    for key in ["maxTimeMS", "collation", "limit", "skip"] {
        if !crate::cursor::read_command_option(key, &options.get(key)?) {
            options.remove(key)?;
        }
    }
    if options.get::<_, Value>("hint")?.is_null() {
        options.remove("hint")?;
    }
    Ok(options)
}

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
        let kind = crate::js::typeof_name(&options);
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
    collection: &Object<'js>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<(Object<'js>, Value<'js>)> {
    let ctx = collection.ctx();
    let opts = find_options(ctx, projection, options)?;
    reject_operation_session(opts.as_value())?;
    let explain: Value = opts.get("explain")?;
    let cursor = construct(ctx, "Cursor", (mongo(collection)?, collection.clone(), query, opts))?;
    Ok((cursor, explain))
}

fn find<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let (cursor, explain) = make_find(&collection, query, projection, options)?;
    if truthy(&explain)? {
        return call(&cursor, "explain", (explain,));
    }
    msh(collection.ctx()).set("currentCursor", cursor.clone())?;
    Ok(cursor.into_value())
}

fn find_one<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let (cursor, explain) = make_find(&collection, query, projection, options)?;
    cursor.get::<_, Object>("_options")?.set("limit", 1)?;
    if truthy(&explain)? {
        return call(&cursor, "explain", (explain,));
    }
    let result = call(&cursor, "next", ())?;
    call::<()>(&cursor, "close", ())?;
    Ok(result)
}

pub(super) fn pipeline_options<'js>(ctx: &Ctx<'js>, args: Vec<Value<'js>>) -> Result<(Array<'js>, Object<'js>)> {
    let (pipeline, options) = crate::cursor::aggregation_arguments(ctx, args)?;
    let options = crate::cursor::aggregation_options(ctx, options)?;
    Ok((pipeline, options))
}

pub(super) fn aggregation_cursor<'js>(
    collection: &Object<'js>,
    pipeline: Array<'js>,
    options: Object<'js>,
) -> Result<Object<'js>> {
    construct(
        collection.ctx(),
        "AggregationCursor",
        (mongo(collection)?, database(collection)?, name(collection)?, pipeline, options),
    )
}

fn aggregate<'js>(This(collection): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    let (pipeline, options) = pipeline_options(ctx, args)?;
    reject_operation_session(options.as_value())?;
    let explain: Value = options.get("explain")?;
    let cursor = aggregation_cursor(&collection, pipeline, without(&options, &["explain"])?)?;
    crate::cursor::finish_aggregation(cursor, explain)
}

pub(super) enum QueryCommand<'js> {
    Count,
    Distinct(Value<'js>),
}

/// Explainable forwards its own option set without the normal read helper's
/// validation and preliminary filter walk.
pub(super) fn query_command<'js>(
    collection: &Object<'js>,
    kind: QueryCommand<'js>,
    query: Value<'js>,
    options: Value<'js>,
    mode: super::CommandMode,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    if mode == super::CommandMode::Execute {
        crate::convert::prepare_query(&query)?;
    }
    let explain_count = matches!(kind, QueryCommand::Count) && mode == CommandMode::Explain;
    let (command, fields): (_, &[_]) = match kind {
        QueryCommand::Count => (
            object!(ctx; "count" => name(collection)?, "query" => if crate::js::nullish(&query) { Object::new(ctx.clone())?.into_value() } else { query }),
            &["limit", "skip", "hint", "maxTimeMS", "collation", "readConcern", "comment"],
        ),
        QueryCommand::Distinct(field) => (
            object!(ctx; "distinct" => name(collection)?, "key" => field, "query" => or_object(ctx, query)?),
            match mode {
                super::CommandMode::Execute => &["collation", "maxTimeMS", "comment", "readConcern", "hint"],
                super::CommandMode::Explain => &["collation", "maxTimeMS"],
            },
        ),
    };
    let options = match mode {
        super::CommandMode::Execute => read_options(ctx, options, fields)?,
        super::CommandMode::Explain if explain_count => return assign(ctx, (command, options)),
        super::CommandMode::Explain => pick(ctx, options, fields)?,
    };
    assign(ctx, (command, options))
}

fn count<'js>(This(collection): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    internal::<()>(
        collection.ctx(),
        "deprecated",
        ("Collection.count() is deprecated. Use countDocuments or estimatedDocumentCount.",),
    )?;
    reject_operation_session(&options)?;
    run::<Object>(
        &collection,
        query_command(&collection, QueryCommand::Count, query, options, CommandMode::Execute)?,
        true,
    )?
    .get("n")
}

fn count_documents<'js>(This(collection): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<f64> {
    let ctx = collection.ctx();
    reject_operation_session(&options)?;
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
    let cursor = aggregation_cursor(
        &collection,
        pipeline,
        pick(ctx, options, &["hint", "maxTimeMS", "collation", "comment", "readConcern", "signal"])?,
    )?;
    if !crate::js::nullish(&explain) {
        call::<Value>(&cursor, "explain", (command_explain_verbosity(explain)?,))?;
        return Ok(0.0);
    }
    let first: Value = call(&cursor, "next", ())?;
    call::<Value>(&cursor, "close", ())?;
    if first.is_null() {
        Ok(0.0)
    } else {
        to_number(get(&first, "n")?)
    }
}

fn estimated_count<'js>(This(collection): This<Object<'js>>, options: Value<'js>) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    reject_operation_session(&options)?;
    let command = assign(
        ctx,
        (
            object!(ctx; "count" => name(&collection)?),
            read_options(ctx, options, &["maxTimeMS", "comment", "readConcern", "collation"])?,
        ),
    )?;
    run::<Object>(&collection, command, true)?.get("n")
}

fn distinct<'js>(
    This(collection): This<Object<'js>>,
    field: Value<'js>,
    query: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let ctx = collection.ctx();
    reject_operation_session(&options)?;
    let explain: Value = get(&options, "explain")?;
    let command = query_command(&collection, QueryCommand::Distinct(field), query, options, CommandMode::Execute)?;
    if !crate::js::nullish(&explain) {
        let verbosity = command_explain_verbosity(explain)?;
        return run(&collection, object!(ctx; "explain" => command, "verbosity" => verbosity), true);
    }
    run::<Object>(&collection, command, true)?.get("values")
}

pub(super) fn register<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "find", 3, positional!(find; 0, 1, 2))?;
    method(proto, "findOne", 3, positional!(find_one; 0, 1, 2))?;
    method(proto, "aggregate", 0, aggregate)?;
    method(proto, "count", 2, positional!(count; 0, 1))?;
    method(proto, "countDocuments", 2, positional!(count_documents; 0, 1))?;
    method(proto, "estimatedDocumentCount", 1, positional!(estimated_count; 0))?;
    method(proto, "distinct", 3, positional!(distinct; 0, 1, 2)).map(drop)
}
