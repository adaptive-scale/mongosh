//! Warnings that the shell prints once per session.

use std::{cell::RefCell, collections::HashSet};

use rquickjs::{Ctx, JsLifetime};

use crate::js::{install, state};

#[derive(Default)]
struct Printed(RefCell<HashSet<String>>);

// SAFETY: the texts are plain Rust strings.
unsafe impl<'js> JsLifetime<'js> for Printed {
    type Changed<'to> = Self;
}

pub(crate) fn register(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    install(ctx, Printed::default())
}

/// Print a warning unless this session has already shown the same text.
pub(crate) fn once(ctx: &Ctx<'_>, text: impl Into<String>) {
    let text = text.into();
    let printed = state::<Printed>(ctx);
    if !printed.0.borrow().contains(&text) {
        crate::process::write_text(&format!("{text}\n"), false);
        printed.0.borrow_mut().insert(text);
    }
}

pub(crate) fn deprecated(ctx: &Ctx<'_>, text: impl std::fmt::Display) {
    once(ctx, format!("DeprecationWarning: {text}"));
}
