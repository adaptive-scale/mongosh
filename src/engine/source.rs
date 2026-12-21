//! Source text and the mapping for a single QuickJS evaluation.

use rquickjs::{
    class::{JsClass, Trace, Tracer, Writable},
    Constructor, Ctx, JsLifetime, Result,
};

use crate::lexer::SourceMap;

pub(crate) struct SourceFrame {
    pub filename: String,
    pub source: String,
    pub map: SourceMap,
}

impl SourceFrame {
    pub(super) fn new(filename: &str, source: &str) -> Self {
        Self { filename: filename.to_owned(), source: source.to_owned(), map: SourceMap::default() }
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
