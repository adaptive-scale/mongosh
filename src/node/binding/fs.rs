//! `internalBinding('fs')`.
//!
//! Every operation reads its JavaScript arguments first and becomes a closure
//! over plain data. The same closure serves the synchronous form and the
//! callback and promise forms, which run it on a worker thread.

use rquickjs::{convert::List, Ctx, Exception, Function, IntoJs, Object, Result, Value};

use super::functions;
use crate::{js::object, node::bytes, scheduler::pending};

mod arguments;
pub(in crate::node) mod failure;
pub(in crate::node) mod files;
mod operations;
mod output;

use arguments::{Arguments, Position};
use failure::During;
use operations::{Operation, Outcome, OPERATIONS};
use output::Output;

/// JavaScript names an operation by its place in the table.
fn operation(ctx: &Ctx<'_>, index: usize) -> Result<&'static Operation> {
    OPERATIONS.get(index).ok_or_else(|| Exception::throw_message(ctx, "unknown file system operation"))
}

/// Read straight into the caller's buffer, without the copy that a worker needs.
fn read_in_place(arguments: &mut Arguments<'_, '_>) -> Result<Outcome> {
    let (fd, buffer) = (arguments.read()?, arguments.value());
    let (offset, count, Position(position)) = (arguments.read()?, arguments.read()?, arguments.read()?);
    let count = bytes::write(&buffer, |target| {
        let range = bytes::range(target.len(), offset, count);
        files::read(fd, &mut target[range], position)
    })?;
    Ok(count.during("read").map(Output::from))
}

/// Run an operation now. Returns the error instead of throwing it.
fn run<'js>(ctx: Ctx<'js>, index: usize, arguments: Vec<Value<'js>>) -> Result<Object<'js>> {
    let operation = operation(&ctx, index)?;
    let mut input = Arguments::new(&ctx, &arguments);
    let outcome =
        if operation.name == "read" { read_in_place(&mut input)? } else { (operation.prepare)(&mut input)?() };
    Ok(match outcome {
        Ok(output) => object!(ctx; "value" => output.into_value(&ctx, &arguments)?),
        Err(failure) => object!(ctx; "error" => failure),
    })
}

/// Run an operation on a worker thread and then call `callback(error, value)`.
fn submit<'js>(ctx: Ctx<'js>, index: usize, arguments: Vec<Value<'js>>, callback: Function<'js>) -> Result<()> {
    let work = (operation(&ctx, index)?.prepare)(&mut Arguments::new(&ctx, &arguments))?;
    pending::spawn_blocking(&ctx, callback, arguments, move || {
        let outcome = work();
        pending::finish(move |ctx, arguments| {
            Ok(match outcome {
                Ok(output) => vec![Value::new_null(ctx.clone()), output.into_value(ctx, arguments)?],
                Err(failure) => vec![failure.into_js(ctx)?],
            })
        })
    });
    Ok(())
}

pub(super) fn fs<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    let operations: Vec<_> = OPERATIONS.iter().map(|operation| List((operation.name, operation.request))).collect();
    binding.set("operations", operations)?;
    functions!(ctx, binding; "run" => run; "submit" => submit;);
    Ok(())
}
