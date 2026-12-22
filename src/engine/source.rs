//! File evaluation context and the source frames used by diagnostics.

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    CatchResultExt, Class, Constructor, Ctx, Function, JsLifetime, Object, Result, ThrowResultExt, Value,
};

use crate::lexer::SourceMap;

use super::{msh, Input};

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
        let internals = msh(ctx);
        internals.set("lastSource", frame.clone())?;
        if is_file {
            internals.get::<_, Function>("rememberFileSource")?.call::<_, ()>((filename, frame.clone()))?;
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

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    msh(ctx).set("lastSource", Value::new_null(ctx.clone()))?;
    ctx.eval::<(), _>(
        r#"
        (() => {
            const errors = new WeakMap();
            const getError = errors.get.bind(errors);
            const setError = errors.set.bind(errors);
            const files = new Map();
            Object.defineProperties(__msh, {
                fileSource: { value: files.get.bind(files) },
                rememberFileSource: { value: files.set.bind(files) },
                errorSource: { value: getError },
                rememberErrorSource: { value(error, frame) {
                    if (getError(error) === undefined) setError(error, frame);
                } }
            });
        })();
    "#,
    )
}

pub(super) fn record_error<'js>(ctx: &Ctx<'js>, error: &Object<'js>, frame: Class<'js, SourceFrame>) {
    let _ = msh(ctx)
        .get::<_, Function>("rememberErrorSource")
        .and_then(|remember| remember.call::<_, ()>((error.clone(), frame)))
        .catch(ctx);
}

pub(crate) fn current<'js>(ctx: &Ctx<'js>) -> Result<Option<Class<'js, SourceFrame>>> {
    msh(ctx).get("lastSource")
}

pub(crate) fn of_error<'js>(error: &Object<'js>) -> Result<Option<Class<'js, SourceFrame>>> {
    msh(error.ctx()).get::<_, Function>("errorSource")?.call((error.clone(),))
}

pub(crate) fn for_file<'js>(ctx: &Ctx<'js>, filename: &str) -> Result<Option<Class<'js, SourceFrame>>> {
    msh(ctx).get::<_, Function>("fileSource")?.call((filename,))
}

pub(crate) fn evaluate_file(ctx: &Ctx<'_>, source: &str, filename: &str) -> Result<()> {
    let globals = ctx.globals();
    let internals = msh(ctx);
    let previous_filename: Value = globals.get("__filename")?;
    let previous_dirname: Value = globals.get("__dirname")?;
    let previous_source: Value = internals.get("lastSource")?;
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
    // Restore every binding while keeping each exception alive independently.
    let restore_source = internals.set("lastSource", previous_source).catch(ctx);
    let restore_filename = globals.set("__filename", previous_filename).catch(ctx);
    let restore_dirname = globals.set("__dirname", previous_dirname).catch(ctx);
    match result {
        Ok(_) => restore_source.and(restore_filename).and(restore_dirname).throw(ctx),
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
