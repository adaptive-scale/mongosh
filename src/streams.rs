//! Atlas Stream Processing: the `sp` global and the processors it manages.

use rquickjs::{
    function::{Opt, This},
    object::Property,
    proxy::{ProxyHandler, ProxyProperty, ProxyReceiver, ProxyTarget},
    Array, Coerced, Ctx, Function, Object, Proxy, Result, Value,
};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    errors,
    handles::{Database, Helper},
    js::{assign, call, constructor_prototype, hidden, object, truthy, ShellSymbol},
    runtime, scheduler,
};

/// Commands without documents wait this long before asking for more.
const EMPTY_BATCH_DELAY_MS: f64 = 1000.0;
/// The type of a list whose documents print completely.
pub(crate) const LIST_TYPE: &str = "StreamsListResult";

const METHODS: &[&str] = &[
    "getProcessor",
    "process",
    "createStreamProcessor",
    "listStreamProcessors",
    "listConnections",
    "listWorkspaceDefaults",
];

fn run<'js>(streams: &Helper<'js>, command: Object<'js>) -> Result<Object<'js>> {
    crate::command::run_named(&streams.mongo(), "admin", command, Default::default())
}

/// Every unknown property of `sp` names a processor.
fn new_streams<'js>(ctx: Ctx<'js>, This(receiver): This<Value<'js>>, database: Database<'js>) -> Result<Object<'js>> {
    let streams = Helper::new(&constructor_prototype(&ctx, &receiver)?, database)?;
    let lookup =
        |ProxyTarget(target): ProxyTarget<'js>, ProxyProperty(property): ProxyProperty<'js>, _: ProxyReceiver<'js>| {
            let value: Value = target.get(property.clone())?;
            let name = property.as_string().map(rquickjs::String::to_string).transpose()?;
            match name.filter(|name| value.is_undefined() && !name.starts_with('_')) {
                Some(name) => processor(&target, object!(target.ctx(); "name" => name)).map(Object::into_value),
                None => Ok(value),
            }
        };
    let handler = ProxyHandler::new(ctx.clone())?.with_getter(lookup)?;
    Ok(Proxy::new(ctx, (*streams).clone(), handler)?.into_inner())
}

/// `sp` without a connection. It exists, but its methods fail.
pub(crate) fn disconnected<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>> {
    let streams = Object::new_proto(ctx.clone(), Some(&ShellClass::Streams.prototype(ctx)?))?;
    for name in METHODS {
        let fail = |ctx: Ctx<'js>| Err::<(), _>(crate::shell::no_database(&ctx));
        hidden(&streams, name, Function::new(ctx.clone(), fail)?)?;
    }
    Ok(streams)
}

fn processor<'js>(streams: &Object<'js>, description: Object<'js>) -> Result<Object<'js>> {
    ShellClass::StreamProcessor.construct(streams.ctx(), (streams.clone(), description))
}

fn new_processor<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    streams: Helper<'js>,
    description: Object<'js>,
) -> Result<Object<'js>> {
    let processor = Object::new_proto(ctx.clone(), Some(&constructor_prototype(&ctx, &receiver)?))?;
    hidden(&processor, "_streams", streams)?;
    // The name comes first when the shell prints the processor.
    processor.set("name", description.get::<_, Value>("name")?)?;
    assign(&ctx, (processor, description))
}

fn pipeline<'js>(ctx: &Ctx<'js>, value: Opt<Value<'js>>) -> Result<Array<'js>> {
    value.0.and_then(Value::into_array).ok_or_else(|| errors::invalid(ctx, "Invalid pipeline"))
}

fn set_options<'js>(command: &Object<'js>, options: &Opt<Value<'js>>) -> Result<()> {
    match &options.0 {
        Some(options) if truthy(options)? => command.set("options", options),
        _ => Ok(()),
    }
}

/// Run a processor until it ends or Ctrl-C stops it, then remove it.
fn process<'js>(
    ctx: Ctx<'js>,
    This(streams): This<Helper<'js>>,
    stages: Opt<Value<'js>>,
    options: Opt<Value<'js>>,
) -> Result<()> {
    let command = object!(ctx; "processStreamProcessor" => pipeline(&ctx, stages)?);
    set_options(&command, &options)?;
    let started = run(&streams, command)?;
    let name: Value = started.get("name")?;
    let sampled = print_samples(&streams, &name, started.get("cursorId")?);
    // Running a command replaces the error that ended the samples.
    let failure = sampled.is_err().then(|| ctx.catch());
    let removed = runtime::despite_interrupt(|| run(&streams, object!(ctx; "dropStreamProcessor" => name)));
    if removed.is_err() {
        // The server already removed it, or cannot be reached.
        ctx.catch();
    }
    failure.map_or(Ok(()), |failure| Err(ctx.throw(failure)))
}

/// Print what a processor produces until its cursor ends.
fn print_samples<'js>(streams: &Helper<'js>, name: &Value<'js>, mut cursor: Value<'js>) -> Result<()> {
    let ctx = streams.ctx();
    while cursor.get::<Coerced<String>>()?.0 != "0" {
        let command = object!(ctx; "getMoreSampleStreamProcessor" => name, "cursorId" => cursor);
        let batch = run(streams, command)?;
        cursor = batch.get("cursorId")?;
        let messages: Array = batch.get("messages")?;
        for message in messages.iter() {
            crate::shell::output::print_json(ctx, message?)?;
        }
        if messages.is_empty() {
            scheduler::sleep(ctx, EMPTY_BATCH_DELAY_MS)?;
        }
    }
    Ok(())
}

fn create<'js>(
    ctx: Ctx<'js>,
    This(streams): This<Helper<'js>>,
    name: Opt<Value<'js>>,
    stages: Opt<Value<'js>>,
    options: Opt<Value<'js>>,
) -> Result<Object<'js>> {
    let name = name.0.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    let text = name.get::<Coerced<String>>()?.0;
    if !name.is_string() || text.trim().is_empty() {
        return Err(errors::invalid(&ctx, format!("Invalid processor name: {text}")));
    }
    let stages = pipeline(&ctx, stages)?;
    let command = object!(ctx; "createStreamProcessor" => &name, "pipeline" => stages.clone());
    set_options(&command, &options)?;
    run(&streams, command)?;
    let description = object!(ctx; "name" => name, "pipeline" => stages);
    processor(&streams, assign(&ctx, (description, options.0))?)
}

/// Mark an array so that the shell prints it completely.
fn listed<'js>(list: Array<'js>) -> Result<Array<'js>> {
    list.as_object().prop(ShellSymbol::ApiType.get(list.ctx()), Property::from(LIST_TYPE))?;
    Ok(list)
}

fn list_processors<'js>(
    ctx: Ctx<'js>,
    This(streams): This<Helper<'js>>,
    filter: Opt<Value<'js>>,
) -> Result<Array<'js>> {
    let found: Array =
        run(&streams, object!(ctx; "listStreamProcessors" => 1, "filter" => filter.0))?.get("streamProcessors")?;
    let processors = Array::new(ctx.clone())?;
    for description in found.iter::<Object>() {
        let description = description?;
        if truthy(&description.get("name")?)? {
            processors.set(processors.len(), processor(&streams, description)?)?;
        }
    }
    // Bound, because the garbage collector cannot see into a Rust closure.
    let show = Function::new(ctx.clone(), |descriptions: Array<'js>| descriptions)?;
    let descriptions: Function = call(&show, "bind", (Value::new_undefined(ctx.clone()), found))?;
    processors.as_object().prop(ShellSymbol::Printable.get(&ctx), Property::from(descriptions))?;
    listed(processors)
}

fn list_connections<'js>(
    ctx: Ctx<'js>,
    This(streams): This<Helper<'js>>,
    filter: Opt<Value<'js>>,
) -> Result<Array<'js>> {
    listed(run(&streams, object!(ctx; "listStreamConnections" => 1, "filter" => filter.0))?.get("connections")?)
}

/// Send a command about one processor, together with the options of the caller.
fn manage<'js>(processor: &Object<'js>, command: &str, options: Option<Value<'js>>) -> Result<Object<'js>> {
    let command = object!(processor.ctx(); command => processor.get::<_, Value>("name")?);
    run(&processor.get("_streams")?, assign(processor.ctx(), (command, options))?)
}

fn modify<'js>(
    ctx: Ctx<'js>,
    This(processor): This<Object<'js>>,
    Opt(change): Opt<Value<'js>>,
    Opt(options): Opt<Value<'js>>,
) -> Result<Object<'js>> {
    let change = match change {
        Some(change) if change.is_array() => {
            let stages = object!(ctx; "pipeline" => change);
            assign(&ctx, (Object::new(ctx.clone())?, options, stages))?.into_value()
        }
        Some(change) if (change.is_object() && !change.is_function()) || change.is_null() => {
            if options.as_ref().map(truthy).transpose()? == Some(true) {
                return Err(errors::invalid(
                    &ctx,
                    "If the first argument to modify is an object, the second argument should not be specified.",
                ));
            }
            change
        }
        _ => return Err(errors::invalid(&ctx, "The first argument to modify must be an array or object.")),
    };
    manage(&processor, "modifyStreamProcessor", Some(change))
}

fn sample<'js>(This(processor): This<Object<'js>>, Opt(options): Opt<Value<'js>>) -> Result<()> {
    let started = manage(&processor, "startSampleStreamProcessor", options)?;
    print_samples(&processor.get("_streams")?, &processor.get("name")?, started.get("cursorId")?)
}

/// The value behind the `sp` global of a database.
pub(crate) fn of<'js>(ctx: &Ctx<'js>, database: Database<'js>) -> Result<Object<'js>> {
    ShellClass::Streams.construct(ctx, (database,))
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::Streams, "Streams")?;
    Helper::reveal(&class.proto)?;
    class.printable(|| "Atlas Stream Processing")?;
    crate::js::methods! { in class;
        "getProcessor"(1) => |This(streams): This<Object<'js>>, description| processor(&streams, description), "Returns the stream processor with the given name.";
        "process"(2) => process, "Runs a pipeline until it ends or Ctrl-C stops it, and prints its results.";
        "createStreamProcessor"(3) => create, "Creates a named stream processor.";
        "listStreamProcessors"(1) => list_processors, "Lists the stream processors.";
        "listConnections"(1) => list_connections, "Lists the connections of the workspace.";
        "listWorkspaceDefaults"(0) => |ctx: Ctx<'js>, This(streams): This<Helper<'js>>| run(&streams, object!(ctx; "listWorkspaceDefaults" => 1)), "Returns the default and largest tier of the workspace.";
    }
    let _: Function = class.finish(1, new_streams)?;

    let mut class = ClassBuilder::new(ctx, ShellClass::StreamProcessor, "Stream processor")?;
    crate::js::methods! { in class;
        "start"(1) => |This(processor), Opt(options)| manage(&processor, "startStreamProcessor", options), "Starts the stream processor.";
        "stop"(1) => |This(processor), Opt(options)| manage(&processor, "stopStreamProcessor", options), "Stops the stream processor.";
        "drop"(1) => |This(processor), Opt(options)| manage(&processor, "dropStreamProcessor", options), "Removes the stream processor.";
        "stats"(1) => |This(processor), Opt(options)| manage(&processor, "getStreamProcessorStats", options), "Returns statistics about the stream processor.";
        "modify"(2) => modify, "Changes the pipeline or the options of the stream processor.";
        "sample"(1) => sample, "Prints results of the stream processor until Ctrl-C stops it.";
    }
    class.finish(2, new_processor).map(drop)
}
