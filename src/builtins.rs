//! QuickJS's builtins, adjusted to behave as they do in Node.

use rquickjs::{Ctx, Result};

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    ctx.eval::<(), _>(include_str!("builtins.js"))?;
    crate::js::Intrinsics::capture(ctx)
}
