//! Explain verbosity as shell methods accept it.

use rquickjs::{Ctx, IntoJs, Result, Value};

use crate::{
    errors::invalid,
    js::{nullish, property as get},
};

pub(crate) fn explain_verbosity<'js>(ctx: Ctx<'js>, verbosity: Value<'js>) -> Result<Value<'js>> {
    match verbosity.as_bool() {
        Some(true) => "allPlansExecution".into_js(&ctx),
        Some(false) => "queryPlanner".into_js(&ctx),
        None if verbosity.is_undefined() => "queryPlanner".into_js(&ctx),
        None if verbosity.is_string() => Ok(verbosity),
        _ => Err(invalid(&ctx, "verbosity must be a string")),
    }
}

/// Resolve an explain option as the driver does. An object can name its verbosity.
pub(crate) fn command_explain_verbosity<'js>(explain: Value<'js>) -> Result<Value<'js>> {
    let ctx = explain.ctx().clone();
    if explain.is_string() || explain.is_bool() {
        return explain_verbosity(ctx, explain);
    }
    let verbosity: Value = get(&explain, "verbosity")?;
    if nullish(&verbosity) {
        "allPlansExecution".into_js(&ctx)
    } else {
        Ok(verbosity)
    }
}
