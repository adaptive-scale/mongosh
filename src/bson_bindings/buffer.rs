//! The buffers inside BSON values.
//!
//! They are Node.js Buffers, but most of them are only stored or displayed.
//! Until something needs a method of Node's `Buffer`, they have a small class
//! of their own. `adopt` then puts Node's prototype behind it.

use std::fmt::Write;

use rquickjs::{function::This, object::Property, Constructor, Ctx, Function, Object, Result, TypedArray};

use super::constructor;
use crate::js::ShellSymbol;

pub(super) fn register(bson: &Object<'_>) -> Result<()> {
    let ctx = bson.ctx();
    let load = Function::new(ctx.clone(), |ctx: Ctx<'_>| crate::node::builtin::<Object>(&ctx, "buffer").map(|_| ()))?;
    // Uint8Array's species constructor preserves the Buffer prototype when slicing a view.
    let create: Function = ctx.eval(
        r#"
        (load => {
            const { get, has, getPrototypeOf, setPrototypeOf } = Reflect;
            class Buffer extends Uint8Array {}
            const { prototype } = Buffer;
            // Return the object to read a property from, after loading Node's
            // Buffer if it adds or changes that property.
            const source = (bytes, key) => {
                const changed = key === "toString" || key === "toLocaleString" || key === "slice";
                if (typeof key === "symbol" || (!changed && has(bytes, key))) return bytes;
                load();
                return getPrototypeOf(prototype);
            };
            setPrototypeOf(prototype, new Proxy(Uint8Array.prototype, {
                __proto__: null,
                get: (bytes, key, receiver) => get(source(bytes, key), key, receiver),
                has: (bytes, key) => has(source(bytes, key), key),
            }));
            return Buffer;
        })
        "#,
    )?;
    let buffer: Constructor = create.call((load,))?;
    let prototype: Object = buffer.get("prototype")?;
    let inspect = Function::new(ctx.clone(), inspect)?;
    let custom = ShellSymbol::Inspect.get(ctx);
    prototype.prop(custom, Property::from(inspect.clone()).writable().configurable())?;
    prototype.prop("inspect", Property::from(inspect).writable().configurable())?;
    bson.set("Buffer", buffer)
}

/// Make the existing buffers instances of Node's `Buffer`, and create later
/// ones with its class.
pub(crate) fn adopt<'js>(ctx: Ctx<'js>, class: Constructor<'js>) -> Result<()> {
    let prototype: Object = constructor(&ctx, "Buffer")?.get("prototype")?;
    prototype.set_prototype(Some(&class.get("prototype")?))?;
    prototype.remove("constructor")?;
    prototype.remove("inspect")?;
    prototype.remove(ShellSymbol::Inspect.get(&ctx))?;
    super::library(&ctx).set("Buffer", class)
}

pub(crate) fn from_bytes<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> Result<TypedArray<'js, u8>> {
    let bytes = TypedArray::new_copy(ctx.clone(), bytes)?;
    bytes.as_object().set_prototype(Some(&constructor(ctx, "Buffer")?.get("prototype")?))?;
    Ok(bytes)
}

fn inspect(This(value): This<TypedArray<'_, u8>>) -> String {
    const MAX_BYTES: usize = 50;
    let bytes = crate::js::bytes(&value);
    let mut output = String::from("<Buffer");
    for byte in bytes.iter().take(MAX_BYTES) {
        write!(output, " {byte:02x}").expect("writing to a String succeeds");
    }
    if bytes.len() > MAX_BYTES {
        let remaining = bytes.len() - MAX_BYTES;
        let unit = if remaining == 1 { "byte" } else { "bytes" };
        write!(output, " ... {remaining} more {unit}").expect("writing to a String succeeds");
    }
    if bytes.is_empty() {
        output.push(' ');
    }
    output.push('>');
    output
}
