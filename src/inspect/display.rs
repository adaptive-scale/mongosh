//! Formatting with the user's display settings.

use rquickjs::{Ctx, Object, Result, Value};

use crate::settings::{startup, user};

pub(crate) fn unlimited_options(opts: &Object<'_>) -> Result<()> {
    for key in super::UNLIMITED_OPTIONS {
        opts.set(key, f64::INFINITY)?;
    }
    Ok(())
}

pub(crate) fn options<'js>(ctx: &Ctx<'js>, display: bool) -> Result<Object<'js>> {
    let startup = startup(ctx);
    let user = user(ctx);
    let opts = Object::new(ctx.clone())?;
    opts.set("colors", startup.colors)?;
    opts.set("breakLength", 80)?;
    if display && startup.inspect_batch_fully() {
        unlimited_options(&opts)?;
    } else {
        opts.set("depth", user.get::<_, Value>("inspectDepth")?)?;
    }
    opts.set("compact", user.get::<_, Value>("inspectCompact")?)?;
    Ok(opts)
}

pub(crate) fn inspect<'js>(ctx: &Ctx<'js>, value: Value<'js>, options: Object<'js>) -> Result<String> {
    super::function(ctx).call((value, options))
}

pub(crate) fn inspect_for_display<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> Result<String> {
    inspect(ctx, value, options(ctx, true)?)
}
