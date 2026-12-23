//! The evaluated sources that error locations refer to.

use std::{cell::RefCell, collections::HashMap};

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    CatchResultExt, Class, Constructor, Ctx, Function, JsLifetime, Object, Result,
};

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
    pub(crate) fn install<'js>(
        ctx: &Ctx<'js>,
        filename: &str,
        source: &str,
        is_file: bool,
    ) -> Result<Class<'js, Self>> {
        let frame = if is_file { Self::remember(ctx, filename, source)? } else { Self::create(ctx, filename, source)? };
        state::<Sources>(ctx).last.replace(Some(frame.clone()));
        Ok(frame)
    }

    /// Keep the source of a file for error locations, without making it current.
    pub(crate) fn remember<'js>(ctx: &Ctx<'js>, filename: &str, source: &str) -> Result<Class<'js, Self>> {
        let frame = Self::create(ctx, filename, source)?;
        state::<Sources>(ctx).files.borrow_mut().insert(filename.to_owned(), frame.clone());
        Ok(frame)
    }

    fn create<'js>(ctx: &Ctx<'js>, filename: &str, source: &str) -> Result<Class<'js, Self>> {
        let frame = Self {
            filename: filename.to_owned(),
            source: source.to_owned(),
            map: SourceMap::default(),
            syntax_error: false,
        };
        Class::instance(ctx.clone(), frame)
    }
}

// SAFETY: source frames own Rust strings and offsets only.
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
        r"
        (() => {
            const errors = new WeakMap();
            const get = errors.get.bind(errors);
            const set = errors.set.bind(errors);
            return { get, remember(error, frame) { if (get(error) === undefined) set(error, frame); } };
        })()
    ",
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

pub(crate) fn record_error<'js>(ctx: &Ctx<'js>, error: &Object<'js>, frame: Class<'js, SourceFrame>) {
    let _ = state::<Sources>(ctx).remember_error.call::<_, ()>((error.clone(), frame)).catch(ctx);
}

/// Make an earlier source current again.
pub(crate) fn restore<'js>(ctx: &Ctx<'js>, frame: Option<Class<'js, SourceFrame>>) {
    state::<Sources>(ctx).last.replace(frame);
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
