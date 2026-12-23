//! Node's library files (`vendor/node`) and mongo-sh's own scripts (`js`), as
//! the bytecode that `build.rs` made of them.

use std::ops::Range;

use rquickjs::{qjs, Ctx, Error, Function, Result, Value};

// The tables of ids, sorted, with the place of each script in the bytecode.
include!(concat!(env!("OUT_DIR"), "/node_scripts.rs"));

static BYTECODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/node_scripts.bin"));

fn find(table: &[(&str, Range<usize>)], id: &str) -> Option<Range<usize>> {
    table.binary_search_by_key(&id, |(name, _)| name).ok().map(|index| table[index].1.clone())
}

fn load<'js>(ctx: &Ctx<'js>, range: Range<usize>) -> Result<Function<'js>> {
    let bytecode = &BYTECODE[range];
    // SAFETY: the build script wrote this bytecode with the same version of the
    // engine. `JS_EvalFunction` takes over the compiled value.
    let function = unsafe {
        let raw = ctx.as_raw().as_ptr();
        let flags = qjs::JS_READ_OBJ_BYTECODE.cast_signed();
        let compiled = qjs::JS_ReadObject(raw, bytecode.as_ptr(), bytecode.len() as _, flags);
        if qjs::JS_IsException(compiled) {
            return Err(Error::Exception);
        }
        let function = qjs::JS_EvalFunction(raw, compiled);
        if qjs::JS_IsException(function) {
            return Err(Error::Exception);
        }
        Value::from_raw(ctx.clone(), function)
    };
    function.get()
}

pub(super) fn has_library(id: &str) -> bool {
    find(LIBRARY, id).is_some()
}

/// One of Node's files, as a function of the names that Node gives it.
pub(super) fn library<'js>(ctx: &Ctx<'js>, id: &str) -> Result<Option<Function<'js>>> {
    find(LIBRARY, id).map(|range| load(ctx, range)).transpose()
}

/// One of mongo-sh's own scripts, which each evaluate to a function.
pub(super) fn find_script<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Option<Function<'js>>> {
    find(SCRIPTS, name).map(|range| load(ctx, range)).transpose()
}

/// A script that must exist.
pub(super) fn script<'js>(ctx: &Ctx<'js>, name: &str) -> Result<Function<'js>> {
    find_script(ctx, name)?.ok_or(Error::Unknown)
}
