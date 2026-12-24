//! The globals that Node.js adds to scripts, all created on first use.

use std::cell::OnceCell;

use rquickjs::{
    object::{Accessor, Property},
    Ctx, Function, Object, Result, Value,
};

use super::{builtin, internal, loader, realm, NodeState, PUBLIC_MODULES};
use crate::{js::install, process};

/// Globals that come from a builtin module under the same name.
const MODULE_GLOBALS: &[(&str, &str)] = &[
    ("Buffer", "buffer"),
    ("atob", "buffer"),
    ("btoa", "buffer"),
    ("URL", "url"),
    ("URLSearchParams", "url"),
    ("TextDecoder", "util"),
    ("TextEncoder", "util"),
    ("performance", "perf_hooks"),
];

/// Classes that are globals too, but that scripts cannot list.
const PERFORMANCE_CLASSES: &[&str] = &[
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "PerformanceObserverEntryList",
    "PerformanceResourceTiming",
];

/// Define a global that is computed on first use and can be replaced.
fn lazy<'js>(
    ctx: &Ctx<'js>,
    name: &'static str,
    enumerable: bool,
    create: impl Fn(&Ctx<'js>) -> Result<Value<'js>> + 'js,
) -> Result<()> {
    let define = move |ctx: &Ctx<'js>, value: Value<'js>| {
        let property = Property::from(value).writable().configurable();
        ctx.globals().prop(name, if enumerable { property.enumerable() } else { property })
    };
    let get = move |ctx: Ctx<'js>| {
        let value = create(&ctx)?;
        define(&ctx, value.clone())?;
        Ok::<_, rquickjs::Error>(value)
    };
    let accessor = Accessor::from(get).set(move |ctx: Ctx<'js>, value: Value<'js>| define(&ctx, value)).configurable();
    ctx.globals().prop(name, if enumerable { accessor.enumerable() } else { accessor })
}

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    super::process::start_clock();
    let global = ctx.globals();
    let timer_functions = Object::new(ctx.clone())?;
    for name in ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate"] {
        timer_functions.set(name, global.get::<_, Function>(name)?)?;
    }
    install(
        ctx,
        NodeState {
            directory: process::cwd(),
            process: global.get("process")?,
            timer_functions,
            queue_microtask: global.get("queueMicrotask")?,
            realm: OnceCell::new(),
            loader: OnceCell::new(),
            es_modules: OnceCell::new(),
            emit_exit: OnceCell::new(),
        },
    )?;
    for &name in PUBLIC_MODULES {
        lazy(ctx, name, name == "crypto", move |ctx| builtin(ctx, name))?;
    }
    lazy(ctx, "require", true, |ctx| loader::shell_require(ctx))?;
    for &(name, module) in MODULE_GLOBALS {
        lazy(ctx, name, true, move |ctx| builtin::<Object>(ctx, module)?.get(name))?;
    }
    for &name in PERFORMANCE_CLASSES {
        lazy(ctx, name, false, move |ctx| builtin::<Object>(ctx, "perf_hooks")?.get(name))?;
    }
    for name in ["CustomEvent", "Event", "EventTarget"] {
        lazy(ctx, name, false, move |ctx| internal::<Object>(ctx, "internal/event_target")?.get(name))?;
    }
    for name in ["DOMException", "structuredClone"] {
        lazy(ctx, name, false, move |ctx| {
            realm(ctx)?.get::<_, Function>("internalBinding")?.call::<_, Object>(("messaging",))?.get(name)
        })?;
    }
    global.prop("global", Property::from(global.clone()).writable().configurable())
}
