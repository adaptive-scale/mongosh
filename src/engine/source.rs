//! File evaluation context and the source frames used by diagnostics.

use std::{cell::RefCell, collections::HashMap};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    CatchResultExt, Class, Constructor, Ctx, Function, JsLifetime, Object, Result, ThrowResultExt, Value,
};

use super::Input;
use crate::{
    js::{js_state, state},
    lexer::SourceMap,
};

pub(crate) struct SourceFrame {
    pub filename: String,
    pub source: String,
    pub map: SourceMap,
    pub syntax_error: bool,
}

impl SourceFrame {
    pub(super) fn install<'js>(
        ctx: &Ctx<'js>,
        filename: &str,
        source: &str,
        is_file: bool,
    ) -> Result<Class<'js, Self>> {
        let frame = Class::instance(
            ctx.clone(),
            Self {
                filename: filename.to_owned(),
                source: source.to_owned(),
                map: SourceMap::default(),
                syntax_error: false,
            },
        )?;
        let sources = state::<Sources>(ctx);
        sources.last.replace(Some(frame.clone()));
        if is_file {
            sources.files.borrow_mut().insert(filename.to_owned(), frame.clone());
        }
        Ok(frame)
    }
}

// Source frames own Rust strings and offsets only.
unsafe impl<'js> JsLifetime<'js> for SourceFrame {
    type Changed<'to> = Self;
}

impl<'js> Trace<'js> for SourceFrame {
    fn trace<'a>(&self, _: Tracer<'a, 'js>) {}
}

impl<'js> JsClass<'js> for SourceFrame {
    const NAME: &'static str = "SourceFrame";
    type Mutable = Writable;

    fn constructor(_: &Ctx<'js>) -> Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

/// The sources that error locations refer to.
struct Sources<'js> {
    last: RefCell<Option<Class<'js, SourceFrame>>>,
    files: RefCell<HashMap<String, Class<'js, SourceFrame>>>,
    // JavaScript keeps these in a weak map, so a frame does not outlive its error.
    of_error: Function<'js>,
    remember_error: Function<'js>,
}

js_state!(Sources);

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    let errors: Object = ctx.eval(
        r#"
        (() => {
            const errors = new WeakMap();
            const get = errors.get.bind(errors);
            const set = errors.set.bind(errors);
            return { get, remember(error, frame) { if (get(error) === undefined) set(error, frame); } };
        })()
    "#,
    )?;
    crate::js::install(
        ctx,
        Sources {
            last: RefCell::default(),
            files: RefCell::default(),
            of_error: errors.get("get")?,
            remember_error: errors.get("remember")?,
        },
    )
}

pub(super) fn record_error<'js>(ctx: &Ctx<'js>, error: &Object<'js>, frame: Class<'js, SourceFrame>) {
    let _ = state::<Sources>(ctx).remember_error.call::<_, ()>((error.clone(), frame)).catch(ctx);
}

pub(crate) fn current<'js>(ctx: &Ctx<'js>) -> Option<Class<'js, SourceFrame>> {
    state::<Sources>(ctx).last.borrow().clone()
}

pub(crate) fn of_error<'js>(error: &Object<'js>) -> Result<Option<Class<'js, SourceFrame>>> {
    state::<Sources>(error.ctx()).of_error.call((error.clone(),))
}

pub(crate) fn for_file<'js>(ctx: &Ctx<'js>, filename: &str) -> Option<Class<'js, SourceFrame>> {
    state::<Sources>(ctx).files.borrow().get(filename).cloned()
}

pub(crate) fn evaluate_file(ctx: &Ctx<'_>, source: &str, filename: &str) -> Result<()> {
    let globals = ctx.globals();
    let previous_filename: Value = globals.get("__filename")?;
    let previous_dirname: Value = globals.get("__dirname")?;
    let previous_source = current(ctx);
    let dirname = match filename.rfind(['/', '\\']) {
        None => ".",
        Some(0) => "/",
        Some(slash) => &filename[..slash],
    };

    globals.set("__filename", filename)?;
    if let Err(error) = globals.set("__dirname", dirname).catch(ctx) {
        let _ = globals.set("__filename", previous_filename).catch(ctx);
        return Err(error.throw(ctx));
    }

    let result = super::evaluate(ctx, Input::File { source, filename });
    state::<Sources>(ctx).last.replace(previous_source);
    // Restore both bindings while keeping each exception alive independently.
    let restore_filename = globals.set("__filename", previous_filename).catch(ctx);
    let restore_dirname = globals.set("__dirname", previous_dirname).catch(ctx);
    match result {
        Ok(_) => restore_filename.and(restore_dirname).throw(ctx),
        Err(thrown) => Err(ctx.throw(thrown)),
    }
}

#[cfg(test)]
mod tests {
    use super::evaluate_file;
    use crate::engine::Engine;

    #[test]
    fn failing_to_set_directory_restores_parent_filename() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.__filename = "parent.js";
                Object.defineProperty(globalThis, "__dirname", {
                    configurable: true,
                    set() { throw "setter failed"; }
                });
            "#,
            )
            .unwrap();
            assert!(evaluate_file(&ctx, "throw 'unexpected evaluation';", "nested/new.js").is_err());
            assert_eq!(ctx.catch().get::<String>().unwrap(), "setter failed");
            assert_eq!(ctx.globals().get::<_, String>("__filename").unwrap(), "parent.js");
        });
    }

    #[test]
    fn failed_restore_preserves_the_script_exception_and_restores_remaining_bindings() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            ctx.eval::<(), _>(
                r#"
                globalThis.directories = [];
                Object.defineProperty(globalThis, "__dirname", {
                    configurable: true,
                    get() { return "parent"; },
                    set(value) { directories.push(value); }
                });
            "#,
            )
            .unwrap();
            let script = r#"
                Object.defineProperty(globalThis, "__filename", {
                    set() { throw "restore failed"; }
                });
                throw "script failed";
            "#;
            assert!(evaluate_file(&ctx, script, "nested/new.js").is_err());
            assert_eq!(ctx.catch().get::<String>().unwrap(), "script failed");
            assert_eq!(ctx.eval::<String, _>("directories.join(',')").unwrap(), "nested,parent");
        });
    }
}
