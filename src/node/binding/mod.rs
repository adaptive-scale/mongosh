//! The native functions that Node's library files reach through
//! `internalBinding(name)`.

use rquickjs::{function::Opt, Class, Ctx, Object, Result, Value};

use crate::{js::continuation, scheduler};

mod buffer;
mod child;
mod constants;
mod crypto;
pub(super) mod fs;
mod histogram;
mod os;
mod string_decoder;
mod text;
mod url;
mod util;
mod zlib;

/// Set native functions on a binding object.
macro_rules! functions {
    ($ctx:expr, $object:expr; $($name:expr => $function:expr;)+) => {{
        $({
            let name = $name;
            $object.set(name, ::rquickjs::Function::new($ctx.clone(), $function)?.with_name(name)?)?;
        })+
    }};
}
pub(super) use functions;

/// Let JavaScript hold a value that itself holds no JavaScript values.
macro_rules! plain_class {
    ($name:ident, $mutable:ident) => {
        // SAFETY: the type has no reference to a context.
        unsafe impl<'js> ::rquickjs::JsLifetime<'js> for $name {
            type Changed<'to> = Self;
        }

        impl<'js> ::rquickjs::class::Trace<'js> for $name {
            fn trace<'a>(&self, _: ::rquickjs::class::Tracer<'a, 'js>) {}
        }

        impl<'js> ::rquickjs::class::JsClass<'js> for $name {
            const NAME: &'static str = stringify!($name);
            type Mutable = ::rquickjs::class::$mutable;

            fn constructor(_: &Ctx<'js>) -> Result<Option<::rquickjs::Constructor<'js>>> {
                Ok(None)
            }
        }
    };
}
use plain_class;

/// Create the native part of a binding. The bootstrap script asks for each one
/// at most once and adds the parts that need no native code.
pub(super) fn create<'js>(ctx: Ctx<'js>, name: String) -> Result<Object<'js>> {
    let binding = Object::new(ctx.clone())?;
    match name.as_str() {
        "async_context_frame" => functions!(ctx, binding;
            "getContinuationPreservedEmbedderData" => |ctx: Ctx<'js>| continuation::get(&ctx);
            "setContinuationPreservedEmbedderData" => |ctx: Ctx<'js>, Opt(data): Opt<Value<'js>>| {
                let data = data.unwrap_or_else(|| Value::new_undefined(ctx.clone()));
                continuation::set(&ctx, &data);
            };
        ),
        "buffer" => buffer::buffer(&ctx, &binding)?,
        "constants" => constants::constants(&ctx, &binding)?,
        "credentials" => os::credentials(&ctx, &binding)?,
        "crypto" => crypto::crypto(&ctx, &binding)?,
        "encoding_binding" => text::encoding(&ctx, &binding)?,
        "fs" => fs::fs(&ctx, &binding)?,
        "icu" => text::icu(&ctx, &binding)?,
        "os" => os::os(&ctx, &binding)?,
        "performance" => {
            functions!(ctx, binding;
                "now" => super::process::milliseconds;
                "origin" => super::process::origin;
                "idleTime" => || scheduler::idle_time().as_secs_f64() * 1000.0;
            );
            binding.set("Histogram", Class::<histogram::Histogram>::create_constructor(&ctx)?)?;
        }
        "process_methods" => super::process::methods(&ctx, &binding)?,
        "process_wrap" => child::processes(&ctx, &binding)?,
        "string_decoder" => string_decoder::string_decoder(&ctx, &binding)?,
        "tty_wrap" => functions!(ctx, binding;
            "isTTY" => fs::files::is_terminal;
        ),
        "types" => util::types(&ctx, &binding)?,
        "url" => url::url(&ctx, &binding)?,
        "uv" => constants::uv(&ctx, &binding)?,
        "util" => util::util(&ctx, &binding)?,
        "zlib" => zlib::zlib(&ctx, &binding)?,
        _ => {}
    }
    Ok(binding)
}
