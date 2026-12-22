//! Find cursors and their query options.

use crate::errors;
use crate::errors::{ErrorClass, ErrorCode};
use rquickjs::{
    function::{Rest, This},
    Coerced, Ctx, Error, Function, Object, Result, Value,
};

use super::{
    argument, assert_number, call, describe_cursor, format_sort, new_abstract, open_batch, set_defined, truthy,
};
use crate::command::{wire_fields, Accept, Execution, Fields, OperationOptions};
use crate::engine::msh;
use crate::js::{assign, instance_of, object};

const FIELDS: &Fields = &[
    ("sort", Accept::Truthy),
    ("projection", Accept::Truthy),
    ("hint", Accept::Truthy),
    ("skip", Accept::Number),
    ("limit", Accept::Number),
    ("batchSize", Accept::Number),
    ("singleBatch", Accept::Boolean),
    ("comment", Accept::Defined),
    ("maxTimeMS", Accept::Number),
    ("readConcern", Accept::Defined),
    ("max", Accept::Truthy),
    ("min", Accept::Truthy),
    ("returnKey", Accept::Boolean),
    ("showRecordId", Accept::Boolean),
    ("tailable", Accept::Boolean),
    ("awaitData", Accept::Boolean),
    ("noCursorTimeout", Accept::Boolean),
    ("allowPartialResults", Accept::Boolean),
    ("collation", Accept::Object),
    ("allowDiskUse", Accept::Boolean),
    ("let", Accept::Truthy),
];
const COUNT_FIELDS: &Fields = &[
    ("limit", Accept::Number),
    ("skip", Accept::Number),
    ("hint", Accept::Truthy),
    ("maxTimeMS", Accept::Number),
    ("collation", Accept::Object),
];

fn new_find<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let cursor = new_abstract(ctx.clone(), argument(&ctx, &args, 0))?;
    let collection = argument(&ctx, &args, 1);
    let filter = argument(&ctx, &args, 2);
    let filter = if filter.is_undefined() { Object::new(ctx.clone())?.into_value() } else { filter };
    crate::convert::prepare_query(&filter)?;
    let input = argument(&ctx, &args, 3);
    let resolved = OperationOptions::resolve(&input)?;
    let options = assign(&ctx, (Object::new(ctx.clone())?, input))?;
    let sort: Value = options.get("sort")?;
    if !crate::js::nullish(&sort) {
        options.set("sort", format_sort(ctx.clone(), Rest(vec![sort]))?)?;
    }
    options.set("readConcern", resolved.read_concern)?;
    super::initial_max_time(&cursor, &options)?;
    cursor.set("_collection", collection)?;
    cursor.set("_filter", filter)?;
    cursor.set("_maxAwaitTimeMS", options.get::<_, Value>("maxAwaitTimeMS")?)?;
    cursor.set("_options", options)?;
    cursor.set("_readPref", resolved.read_preference.for_cursor(&ctx)?)?;
    Ok(cursor)
}

fn query_filter(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = cursor.ctx();
    let filter: Value = cursor.get("_filter")?;
    if !filter.is_null() && (!filter.is_object() || filter.is_array() || filter.is_function()) {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoInvalidArgumentError,
            "Query filter must be a plain object or ObjectId",
        ));
    }
    if let Some(obj) = filter.as_object() {
        if instance_of(obj, crate::bson_bindings::constructor(ctx, "ObjectId")?.as_inner())? {
            return Ok(object!(ctx; "_id" => filter).into_value());
        }
    }
    Ok(filter)
}

/// Expand a projection given as a list of field names.
fn projection(value: Value<'_>) -> Result<Value<'_>> {
    let Some(fields) = value.as_array() else { return Ok(value) };
    let ctx = value.ctx();
    let projection = Object::new(ctx.clone())?;
    if fields.is_empty() {
        projection.set("_id", 1)?;
    }
    for name in fields.iter::<Value>() {
        let name = rquickjs::Atom::from_value(ctx.clone(), &name?)?;
        projection.prop(name, rquickjs::object::Property::from(1).writable().enumerable().configurable())?;
    }
    Ok(projection.into_value())
}

/// Index hints are copied, so an array hint becomes a document.
fn copy_hint(command: &Object<'_>) -> Result<()> {
    let ctx = command.ctx();
    let hint: Value = command.get("hint")?;
    if hint.is_object() && !hint.is_function() {
        command.set("hint", assign(ctx, (Object::new(ctx.clone())?, hint))?)?;
    }
    Ok(())
}

fn command(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let opts: Object = cursor.get("_options")?;
    let collection: Object = cursor.get("_collection")?;
    let command =
        object!(ctx; "find" => collection.get::<_, Value>("_name")?, "filter" => query_filter(This(cursor.clone()))?);
    let command = assign(ctx, (command, wire_fields(ctx, opts.as_value(), FIELDS)?))?;
    copy_hint(&command)?;
    let fields: Value = command.get("projection")?;
    if !fields.is_undefined() {
        command.set("projection", projection(fields)?)?;
    }
    // A negative limit or batch size asks for a single batch of that size.
    let limit = command.get::<_, Value>("limit")?.as_number().unwrap_or_default();
    if limit == 0.0 {
        command.remove("limit")?;
    } else if limit < 0.0 {
        command.set("limit", -limit)?;
        command.set("singleBatch", true)?;
    }
    if let Some(size) = command.get::<_, Value>("batchSize")?.as_number().filter(|size| *size < 0.0) {
        command.remove("batchSize")?;
        if limit == 0.0 || -size < limit.abs() {
            command.set("limit", -size)?;
        }
        command.set("singleBatch", true)?;
    }
    Ok(command)
}

fn open(This(cursor): This<Object<'_>>) -> Result<Object<'_>> {
    let ctx = cursor.ctx();
    let collection: Object = cursor.get("_collection")?;
    let database = collection.get("_database")?;
    let read_preference = cursor.get("_readPref")?;
    let opts: Object = cursor.get("_options")?;
    let options = wire_fields(ctx, opts.as_value(), Execution::FIELDS)?;
    let size: Value = opts.get("batchSize")?;
    if size.as_number().is_some_and(|size| size > 0.0) {
        options.set("batchSize", size)?;
    }
    let tailable: Value = opts.get("tailable")?;
    let await_data: Value = opts.get("awaitData")?;
    set_defined(&options, "maxTimeMS", cursor.get("_maxAwaitTimeMS")?)?;
    set_defined(&options, "comment", opts.get("comment")?)?;
    set_defined(&options, "signal", opts.get("signal")?)?;
    if truthy(&tailable)? {
        options.set("tailable", tailable)?;
    }
    if truthy(&await_data)? {
        options.set("awaitData", await_data)?;
    }
    // Falsy, non-null explain values stay lazy. The driver presents the
    // resulting explain response as the cursor's only document.
    let explain: Value = opts.get("explain")?;
    let explain =
        if crate::js::nullish(&explain) { None } else { Some(crate::collection::command_explain_verbosity(explain)?) };
    open_batch(&cursor, database, options, super::request::Source::Find { read_preference, explain })
}

fn set<'js>(This(cursor): This<Object<'js>>, key: String, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    call::<()>(&cursor, "_assertNotStarted", ())?;
    cursor.get::<_, Object>("_options")?.set(key, argument(cursor.ctx(), &args, 0))?;
    Ok(cursor)
}

pub(super) fn set_batch<'js>(This(cursor): This<Object<'js>>, value: Value<'js>) -> Result<()> {
    call::<()>(&cursor, "_assertNotStarted", ())?;
    cursor.get::<_, Object>("_options")?.set("batchSize", value)
}

pub(super) fn set_max_time<'js>(This(cursor): This<Object<'js>>, value: Value<'js>) -> Result<()> {
    if cursor.get::<_, Option<bool>>("_hasInitialMaxTime")? != Some(true) {
        cursor.get::<_, Object>("_options")?.set("maxTimeMS", value)?;
    }
    Ok(())
}

fn add_option<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let flag = argument(ctx, &args, 0);
    if flag.as_number() == Some(4.0) {
        return Err(crate::cursor::errors::coded(
            ctx,
            ErrorClass::MongoshUnimplementedError,
            ErrorCode::NotImplemented,
            "the slaveOk option is not supported.",
        ));
    }
    let flag = flag.get::<Coerced<String>>()?.0;
    let name = match flag.as_str() {
        "2" => "tailable",
        "8" => "oplogReplay",
        "16" => "noCursorTimeout",
        "32" => "awaitData",
        "64" => return Ok(cursor),
        "128" => "allowPartialResults",
        _ => return Err(errors::invalid(ctx, format!("Unknown option flag number: {flag}."))),
    };
    call(&cursor, "_set", (name, true))
}

fn allow_disk_use<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    let options: Object = cursor.get("_options")?;
    if options.get::<_, Value>("sort")?.is_undefined() {
        return Err(errors::thrown(
            ctx,
            ErrorClass::MongoInvalidArgumentError,
            "Option \"allowDiskUse\" requires a sort specification",
        ));
    }
    let value = argument(ctx, &args, 0);
    call(&cursor, "_set", ("allowDiskUse", value.is_undefined() || truthy(&value)?))
}

fn size(This(cursor): This<Object<'_>>) -> Result<Value<'_>> {
    let ctx = cursor.ctx();
    let collection: Object = cursor.get("_collection")?;
    let opts: Object = cursor.get("_options")?;
    let cmd =
        object!(ctx; "count" => collection.get::<_, Value>("_name")?, "query" => query_filter(This(cursor.clone()))?);
    let cmd = assign(ctx, (cmd, wire_fields(ctx, opts.as_value(), COUNT_FIELDS)?))?;
    copy_hint(&cmd)?;
    for key in ["limit", "skip"] {
        match cmd.get::<_, Value>(key)?.as_number() {
            Some(0.0) => cmd.remove(key)?,
            Some(number) if key == "limit" => cmd.set(key, number.abs())?,
            _ => {}
        }
    }
    run_read(&cursor, cmd)?.get::<Object>()?.get("n")
}

fn run_read<'js>(cursor: &Object<'js>, command: Object<'js>) -> Result<Value<'js>> {
    let collection: Object = cursor.get("_collection")?;
    let options = crate::command::Options {
        operation: crate::command::Operation::Read,
        read_preference: Some(cursor.get("_readPref")?),
        ..Default::default()
    };
    crate::database::execute(
        &collection.get("_database")?,
        command.into_value(),
        options,
        crate::database::CommandTarget::Database,
    )
}

fn explain<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Value<'js>> {
    let ctx = cursor.ctx();
    let command: Value = call(&cursor, "_command", ())?;
    let verbosity: Function = msh(ctx).get("explainVerbosity")?;
    let command =
        object!(ctx; "explain" => command, "verbosity" => verbosity.call::<_, Value>((argument(ctx, &args, 0),))?);
    run_read(&cursor, command)
}

fn reject_tailable(cursor: &Object<'_>, operation: &str) -> Result<()> {
    call::<()>(cursor, "_assertNotStarted", ())?;
    if truthy(&cursor.get::<_, Object>("_options")?.get("tailable")?)? {
        let message = format!("Tailable cursor does not support {operation}");
        return Err(errors::thrown(cursor.ctx(), ErrorClass::MongoTailableCursorError, message));
    }
    Ok(())
}

fn integer_option<'js>(cursor: Object<'js>, Rest(args): Rest<Value<'js>>, operation: &str) -> Result<Object<'js>> {
    reject_tailable(&cursor, operation)?;
    let value = argument(cursor.ctx(), &args, 0);
    assert_number(&value, operation)?;
    call(&cursor, "_set", (operation, value))
}

fn max_await<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(cursor.ctx(), &args, 0);
    if !value.is_number() {
        return Err(errors::thrown(
            cursor.ctx(),
            ErrorClass::MongoInvalidArgumentError,
            "Argument for maxAwaitTimeMS must be a number",
        ));
    }
    call::<()>(&cursor, "_assertNotStarted", ())?;
    cursor.set("_maxAwaitTimeMS", value)?;
    Ok(cursor)
}

fn set_pref<'js>(This(cursor): This<Object<'js>>, args: Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    call::<()>(&cursor, "_assertNotStarted", ())?;
    let pref = argument(ctx, &args, 0);
    if !pref.is_string() {
        let constructor: Object = msh(ctx).get("ReadPreference")?;
        let valid = match pref.as_object() {
            Some(object) => instance_of(object, &constructor)?,
            None => false,
        };
        if !valid {
            let pref = pref.get::<Coerced<String>>()?.0;
            return Err(errors::thrown(
                ctx,
                ErrorClass::MongoInvalidArgumentError,
                format!("Invalid read preference: {pref}"),
            ));
        }
    }
    let normalize: Function = msh(ctx).get("normalizeReadPreference")?;
    let pref: Value = normalize.call((args,))?;
    cursor.set("_readPref", pref)?;
    Ok(cursor)
}

fn sort<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let ctx = cursor.ctx();
    reject_tailable(&cursor, "sorting")?;
    let spec = format_sort(ctx.clone(), Rest(vec![argument(ctx, &args, 0)]))?;
    call(&cursor, "_set", ("sort", spec))
}

fn tailable<'js>(This(cursor): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let options = argument(cursor.ctx(), &args, 0);
    if options.is_null() {
        return Err(crate::errors::nullish_property(&options, "awaitData"));
    }
    call::<Value>(&cursor, "_set", ("tailable", true))?;
    if crate::js::property::<Coerced<bool>>(&options, "awaitData")?.0 {
        cursor.get::<_, Object>("_options")?.set("awaitData", true)?;
    }
    Ok(cursor)
}

pub fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let (parent, proto) = super::subclass(ctx)?;
    let methods = Object::new(ctx.clone())?;

    crate::js::methods! { &proto, methods;
        "_command"(0) => command;
        "_open"(0) => open;
        "_set"(2) => set;
        "_setBatchSize"(1) => set_batch;
        "_setMaxTimeMS"(1) => set_max_time;
        "_tailable"(0) => |This(cursor): This<Object<'js>>| Ok::<_, Error>(cursor.get::<_, Object>("_options")?.get::<_, Coerced<bool>>("tailable")?.0);
        "addOption"(1) => add_option, "Sets a legacy query flag by number, such as tailable (2) or noCursorTimeout (16).";
        "allowDiskUse"(1) => allow_disk_use, "Lets the server write temporary files for a blocking sort. Defaults to true when called without an argument.";
        "allowPartialResults"(0) => |This(cursor): This<Object<'js>>| call::<Object>(&cursor, "_set", ("allowPartialResults", true)), "Returns partial results from a sharded cluster when some shards are unavailable.";
    }
    methods.set("batchSize", super::documentation::BATCH_SIZE)?;
    methods.set("close", super::documentation::CLOSE)?;
    crate::js::methods! { &proto, methods;
        "collation"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("collation", argument(cursor.ctx(), &args, 0))), "Sets the collation used to compare strings in the query.";
        "comment"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("comment", argument(cursor.ctx(), &args, 0))), "Attaches a comment to the query; it shows up in logs and the profiler.";
        "count"(0) => |This(cursor): This<Object<'js>>| call::<Value>(&cursor, "size", ()), "Counts the documents matching the query, honouring skip and limit.";
        "explain"(1) => explain, "Returns the query plan for the cursor. Accepts a verbosity mode.";
    }
    methods.set("forEach", super::documentation::FOR_EACH)?;
    methods.set("hasNext", "Returns true when another document is available. May block on a tailable cursor.")?;
    crate::js::methods! { &proto, methods; "hint"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("hint", argument(cursor.ctx(), &args, 0))), "Forces the query to use the given index (name or key pattern)."; }
    for (name, description) in [
        ("isClosed", super::documentation::IS_CLOSED),
        ("isExhausted", super::documentation::IS_EXHAUSTED),
        ("itcount", super::documentation::ITCOUNT),
    ] {
        methods.set(name, description)?;
    }
    crate::js::methods! { &proto, methods; "limit"(1) => |This(cursor), args| integer_option(cursor, args, "limit"), "Sets the maximum number of documents the cursor returns."; }
    methods.set("map", super::documentation::MAP)?;
    crate::js::methods! { &proto, methods;
        "max"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("max", argument(cursor.ctx(), &args, 0))), "Sets the exclusive upper index bound for the query. Requires hint().";
        "maxAwaitTimeMS"(1) => max_await, "Sets how long a tailable awaitData cursor waits for new documents on each getMore.";
        "maxScan"(0) => |This(cursor): This<Object<'js>>| -> Result<()> { Err(errors::coded(cursor.ctx(), ErrorClass::MongoshDeprecatedError, ErrorCode::Deprecated, "`maxScan()` was removed because it was deprecated in MongoDB 4.0")) };
    }
    methods.set("maxTimeMS", "Sets a time limit in milliseconds for the query on the server.")?;
    crate::js::methods! { &proto, methods; "min"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("min", argument(cursor.ctx(), &args, 0))), "Sets the inclusive lower index bound for the query. Requires hint()."; }
    methods.set("next", super::documentation::NEXT)?;
    crate::js::methods! { &proto, methods; "noCursorTimeout"(0) => |This(cursor): This<Object<'js>>| call::<Object>(&cursor, "_set", ("noCursorTimeout", true)), "Keeps the server from closing the cursor after ten idle minutes."; }
    methods.set("objsLeftInBatch", super::documentation::OBJS_LEFT_IN_BATCH)?;
    crate::js::methods! { &proto, methods; "oplogReplay"(0) => |This(cursor): This<Object<'js>>| call::<Object>(&cursor, "_set", ("oplogReplay", true)), "Legacy flag for oplog queries. Ignored by servers since MongoDB 4.4."; }
    methods.set("pretty", super::documentation::PRETTY)?;
    crate::js::methods! { &proto, methods;
        "projection"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("projection", argument(cursor.ctx(), &args, 0))), "Sets which fields the returned documents include.";
        "readConcern"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("readConcern", object!(cursor.ctx(); "level" => argument(cursor.ctx(), &args, 0)))), "Sets the read concern level for the query.";
        "readPref"(3) => set_pref, "Sets the read preference used to route the query.";
        "returnKey"(1) => |This(cursor): This<Object<'js>>, Rest(args)| call::<Object>(&cursor, "_set", ("returnKey", argument(cursor.ctx(), &args, 0))), "When passed true, returns only the index keys of the matching documents.";
        "showRecordId"(0) => |This(cursor): This<Object<'js>>| call::<Object>(&cursor, "_set", ("showRecordId", true)), "Adds a $recordId field with the storage engine record id to each document.";
        "size"(0) => size, "Counts the documents matching the query after applying skip and limit.";
        "skip"(1) => |This(cursor), args| integer_option(cursor, args, "skip"), "Sets how many documents to skip before returning results.";
        "sort"(1) => sort, "Sets the order in which matching documents are returned.";
        "tailable"(1) => tailable, "Makes the cursor tailable so it stays open on a capped collection.";
    }
    methods.set("toArray", super::documentation::TO_ARRAY)?;
    methods.set("tryNext", "Returns the next document if one is ready, without waiting on a tailable cursor.")?;
    proto.set("showDiskLoc", proto.get::<_, Function>("showRecordId")?)?;
    describe_cursor(parent, proto, "Cursor", "Collection Cursor", 4, new_find, methods)
}
