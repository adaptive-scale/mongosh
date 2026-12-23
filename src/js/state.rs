//! Rust state that lives as long as the JavaScript context.
//!
//! Scripts cannot reach these values. Each module stores one type of its own
//! while the engine starts and changes it later through interior mutability.

use rquickjs::{runtime::UserDataGuard, Ctx, Error, JsLifetime, Result};

/// Implement `JsLifetime` for state types whose only lifetime is that of the context.
/// The `'static` form is for state without JavaScript values.
macro_rules! js_state {
    ('static $name:ident) => {
        // SAFETY: the type has no lifetime to change.
        unsafe impl<'js> ::rquickjs::JsLifetime<'js> for $name {
            type Changed<'to> = $name;
        }
    };
    ($($name:ident),+ $(,)?) => {
        $(
            // SAFETY: the type changes only the context lifetime of its fields.
            unsafe impl<'js> ::rquickjs::JsLifetime<'js> for $name<'js> {
                type Changed<'to> = $name<'to>;
            }
        )+
    };
}
pub(crate) use js_state;

/// Let JavaScript hold a Rust value of a type that scripts cannot construct. The type
/// must trace its JavaScript values itself. The `'static` form is for types without any.
macro_rules! native_class {
    ('static $name:ident, $mutable:ident) => {
        $crate::js::js_state!('static $name);

        impl<'js> ::rquickjs::class::Trace<'js> for $name {
            fn trace<'a>(&self, _: ::rquickjs::class::Tracer<'a, 'js>) {}
        }

        $crate::js::native_class!(@class $name, $mutable, stringify!($name));
    };
    ($name:ident, $mutable:ident) => {
        $crate::js::native_class!($name as stringify!($name), $mutable);
    };
    ($name:ident as $js_name:expr, $mutable:ident) => {
        $crate::js::js_state!($name);
        $crate::js::native_class!(@class $name<'js>, $mutable, $js_name);
    };
    (@class $type:ty, $mutable:ident, $js_name:expr) => {
        impl<'js> ::rquickjs::class::JsClass<'js> for $type {
            const NAME: &'static str = $js_name;
            type Mutable = ::rquickjs::class::$mutable;

            fn constructor(_: &::rquickjs::Ctx<'js>) -> ::rquickjs::Result<Option<::rquickjs::Constructor<'js>>> {
                Ok(None)
            }
        }
    };
}
pub(crate) use native_class;

/// Keep a value for the lifetime of the context.
pub(crate) fn install<'js, T>(ctx: &Ctx<'js>, state: T) -> Result<()>
where
    T: JsLifetime<'js>,
    T::Changed<'static>: 'static,
{
    let previous = ctx.store_userdata(state).map_err(|_| Error::Unknown)?;
    debug_assert!(previous.is_none(), "shell state is installed once");
    Ok(())
}

/// Read a value that `install` stored.
pub(crate) fn state<'a, 'js, T>(ctx: &'a Ctx<'js>) -> UserDataGuard<'a, T>
where
    T: JsLifetime<'js>,
    T::Changed<'static>: 'static,
{
    try_state(ctx).expect("shell state is installed at startup")
}

/// Read a value that exists only in some modes of the shell.
pub(crate) fn try_state<'a, 'js, T>(ctx: &'a Ctx<'js>) -> Option<UserDataGuard<'a, T>>
where
    T: JsLifetime<'js>,
    T::Changed<'static>: 'static,
{
    ctx.userdata()
}
