use super::*;

fn read_options<'js>(ctx: &Ctx<'js>, options: Value<'js>, fields: &[&str]) -> Result<Object<'js>> {
    let options = pick(ctx, options, fields)?;
    for key in ["maxTimeMS", "collation"] {
        if !crate::cursor::read_command_option(key, &options.get(key)?) {
            options.remove(key)?;
        }
    }
    if options.get::<_, Value>("hint")?.is_null() {
        options.remove("hint")?;
    }
    Ok(options)
}

fn make_find<'js>(
    collection: &Object<'js>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    let opts = assign(ctx, (Object::new(ctx.clone())?, options))?;
    reject_operation_session(opts.as_value())?;
    if truthy(&projection)? {
        opts.set("projection", projection)?;
    }
    construct(ctx, "Cursor", (mongo(collection)?, collection.clone(), query, opts))
}

fn find<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let cursor = make_find(&collection, query, projection, options)?;
    msh(collection.ctx()).set("currentCursor", cursor.clone())?;
    Ok(cursor)
}

fn find_one<'js>(
    This(collection): This<Object<'js>>,
    query: Value<'js>,
    projection: Value<'js>,
    options: Value<'js>,
) -> Result<Value<'js>> {
    let cursor = make_find(&collection, query, projection, options)?;
    let options: Object = cursor.get("_options")?;
    options.set("limit", 1)?;
    options.set("singleBatch", true)?;
    options.remove("batchSize")?;
    call(&cursor, "next", ())
}

pub(super) fn pipeline_options<'js>(ctx: &Ctx<'js>, args: Vec<Value<'js>>) -> Result<(Array<'js>, Value<'js>)> {
    if args.is_empty() || args[0].is_array() {
        let pipeline = match args.first().and_then(Value::as_array) {
            Some(pipeline) => pipeline.clone(),
            None => Array::new(ctx.clone())?,
        };
        Ok((pipeline, or_object(ctx, argument(ctx, &args, 1))?))
    } else {
        Ok((array(ctx, args)?, Object::new(ctx.clone())?.into_value()))
    }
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
    let Some(options) = options.as_object() else {
        return Err(Exception::throw_type(ctx, "invalid 'in' operand"));
    };
    if options.contains_key("background")? {
        return Err(invalid(ctx, "the background option is not supported for aggregate"));
    }
    reject_operation_session(options.as_value())?;
    let explain: Value = options.get("explain")?;
    let cursor = aggregation_cursor(&collection, pipeline, without(options, &["explain"])?)?;
    if truthy(&explain)? {
        return call(&cursor, "explain", (explain,));
    }
    if call(&cursor, "_hasWriteStage", ())? {
        call::<Value>(&cursor, "hasNext", ())?;
    }
    msh(ctx).set("currentCursor", cursor.clone())?;
    Ok(cursor.into_value())
}

pub(super) fn count_command<'js>(
    collection: &Object<'js>,
    query: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&query)?;
    assign(
        ctx,
        (
            object!(ctx; "count" => name(collection)?, "query" => or_object(ctx, query)?),
            read_options(ctx, options, &["limit", "skip", "hint", "maxTimeMS", "collation", "readConcern", "comment"])?,
        ),
    )
}

fn count<'js>(This(collection): This<Object<'js>>, query: Value<'js>, options: Value<'js>) -> Result<Value<'js>> {
    internal::<()>(
        collection.ctx(),
        "deprecated",
        ("Collection.count() is deprecated. Use countDocuments or estimatedDocumentCount.",),
    )?;
    reject_operation_session(&options)?;
    run::<Object>(&collection, count_command(&collection, query, options)?, true)?.get("n")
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

pub(super) fn distinct_command<'js>(
    collection: &Object<'js>,
    field: Value<'js>,
    query: Value<'js>,
    options: Value<'js>,
) -> Result<Object<'js>> {
    let ctx = collection.ctx();
    crate::convert::prepare_query(&query)?;
    assign(
        ctx,
        (
            object!(ctx; "distinct" => name(collection)?, "key" => field, "query" => or_object(ctx, query)?),
            read_options(ctx, options, &["collation", "maxTimeMS", "comment", "readConcern", "hint"])?,
        ),
    )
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
    let command = distinct_command(&collection, field, query, options)?;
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
