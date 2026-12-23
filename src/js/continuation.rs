//! The value that follows asynchronous code, on which `AsyncLocalStorage` builds.
//!
//! The patched engine carries it to promise reactions and microtasks. The
//! scheduler carries it to the callbacks that it runs.

use rquickjs::{qjs, Ctx, Value};

unsafe extern "C" {
    fn JS_GetContinuationData(ctx: *mut qjs::JSContext) -> qjs::JSValue;
    fn JS_SetContinuationData(ctx: *mut qjs::JSContext, data: qjs::JSValue);
}

pub(crate) fn get<'js>(ctx: &Ctx<'js>) -> Value<'js> {
    // SAFETY: the engine returns a new reference to a value of this runtime.
    unsafe { Value::from_raw(ctx.clone(), JS_GetContinuationData(ctx.as_raw().as_ptr())) }
}

pub(crate) fn set<'js>(ctx: &Ctx<'js>, data: &Value<'js>) {
    let ctx = ctx.as_raw().as_ptr();
    // SAFETY: the value belongs to this runtime, and the engine takes over the new reference.
    unsafe { JS_SetContinuationData(ctx, qjs::JS_DupValue(ctx, data.as_raw())) }
}

/// Run a callback with the value from when it was registered.
pub(crate) fn run_with<'js, T>(ctx: &Ctx<'js>, data: &Value<'js>, run: impl FnOnce() -> T) -> T {
    let previous = get(ctx);
    set(ctx, data);
    let result = run();
    set(ctx, &previous);
    result
}
