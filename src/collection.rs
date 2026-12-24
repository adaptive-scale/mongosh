//! Collection methods at the shell's JavaScript boundary.

use rquickjs::{function::This, Coerced, Ctx, FromJs, Object, Result, Value};

use crate::{
    class_builder::ClassBuilder,
    classes::ShellClass,
    command::{run_on, Execution, Operation, OperationOptions, Options as CommandOptions, Target},
    errors,
    handles::{Collection, Database},
    js::{call, constructor_prototype, truthy},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandMode {
    Execute,
    Explain,
}

mod admin;
mod bulk;
mod explain;
mod indexes;
mod reads;
mod writes;

fn require_document(value: &Value<'_>, message: &str) -> Result<()> {
    if !value.is_object() || value.is_function() {
        return Err(errors::argument(value.ctx(), message));
    }
    Ok(())
}

fn text<'js>(value: Value<'js>) -> Result<String> {
    Ok(value.get::<Coerced<String>>()?.0)
}

fn to_number<'js>(value: Value<'js>) -> Result<f64> {
    let ctx = value.ctx();
    let bson: Object = crate::bson_bindings::library(ctx);
    let long: Object = bson.get("Long")?;
    if call(&long, "isLong", (value.clone(),))? {
        return call(value.as_object().unwrap(), "toNumber", ());
    }
    if truthy(&value)? {
        Ok(value.get::<Coerced<f64>>()?.0)
    } else {
        Ok(0.0)
    }
}

fn string_equals(value: &Value<'_>, expected: &str) -> Result<bool> {
    Ok(value.as_string().map(|s| s.to_string().map(|s| s == expected)).transpose()?.unwrap_or(false))
}

fn run<'js, T: FromJs<'js>>(collection: &Collection<'js>, command: Object<'js>, read: bool) -> Result<T> {
    let operation = if read { Operation::Read } else { Operation::Raw };
    run_on(
        &collection.database(),
        command.into_value(),
        CommandOptions { operation, ..CommandOptions::default() },
        Target::Database,
    )
}

/// Run a read with the options given for that one operation.
fn run_read<'js, T: FromJs<'js>>(
    collection: &Collection<'js>,
    command: Object<'js>,
    options: OperationOptions<'js>,
) -> Result<T> {
    if let Some(concern) = options.read_concern {
        command.set("readConcern", concern)?;
    }
    run_on(
        &collection.database(),
        command.into_value(),
        CommandOptions {
            operation: Operation::Read,
            read_preference: options.read_preference.for_command(collection.ctx())?,
            execution: options.execution,
            ..CommandOptions::default()
        },
        Target::Database,
    )
}

fn run_write<'js, T: FromJs<'js>>(
    collection: &Collection<'js>,
    command: Object<'js>,
    concern: Option<Object<'js>>,
    execution: Execution,
) -> Result<T> {
    if let Some(concern) = concern {
        if execution.timeout.is_some() {
            // The operation's own timeout replaces the one for replication.
            concern.remove("wtimeout")?;
        }
        command.set("writeConcern", concern)?;
    }
    run_on(
        &collection.database(),
        command.into_value(),
        CommandOptions { operation: Operation::CollectionWrite, execution, ..CommandOptions::default() },
        Target::Database,
    )
}

fn constructor<'js>(
    ctx: Ctx<'js>,
    This(receiver): This<Value<'js>>,
    _mongo: Value<'js>,
    database: Database<'js>,
    name: String,
) -> Result<Collection<'js>> {
    Collection::new(&constructor_prototype(&ctx, &receiver)?, database, name)
}

fn explain_verbosity_value<'js>(value: Value<'js>) -> Result<Value<'js>> {
    crate::command::explain_verbosity(value.ctx().clone(), value)
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    let mut class = ClassBuilder::new(ctx, ShellClass::Collection, "Collection Class")?.manual("js-collection");
    Collection::reveal(&class.proto)?;
    class.printable(|This(collection): This<Collection>| collection.full_name())?;
    reads::register(&mut class)?;
    writes::register(&mut class)?;
    indexes::register(&mut class)?;
    admin::register(&mut class)?;
    bulk::register(&mut class)?;
    explain::register(&mut class)?;
    class.finish(3, constructor).map(drop)
}
