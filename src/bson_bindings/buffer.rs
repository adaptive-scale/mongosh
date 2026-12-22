use std::fmt::Write;

use rquickjs::{function::This, object::Property, Constructor, Ctx, Function, Object, Result, TypedArray};

use super::constructor;
use crate::js::ShellSymbol;

pub(super) fn register(bson: &Object<'_>) -> Result<()> {
    let ctx = bson.ctx();
    // Uint8Array's species constructor preserves the Buffer prototype when slicing a view.
    let buffer: Constructor = ctx.eval("(class Buffer extends Uint8Array {})")?;
    let prototype: Object = buffer.get("prototype")?;
    let inspect = Function::new(ctx.clone(), inspect)?;
    let custom = ShellSymbol::Inspect.get(ctx);
    prototype.prop(custom, Property::from(inspect.clone()).writable().configurable())?;
    prototype.prop("inspect", Property::from(inspect).writable().configurable())?;
    bson.set("Buffer", buffer)
}

pub(crate) fn from_bytes<'js>(ctx: &Ctx<'js>, bytes: &[u8]) -> Result<TypedArray<'js, u8>> {
    let bytes = TypedArray::new_copy(ctx.clone(), bytes)?;
    bytes.as_object().set_prototype(Some(&constructor(ctx, "Buffer")?.get("prototype")?))?;
    Ok(bytes)
}

fn inspect(This(value): This<TypedArray<'_, u8>>) -> String {
    const MAX_BYTES: usize = 50;
    // Inspection only reads the bytes and cannot run JS while the view is borrowed.
    let bytes = unsafe { value.as_bytes() }.unwrap_or_default();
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
