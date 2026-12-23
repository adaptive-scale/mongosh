//! QuickJS's builtins, adjusted to behave as they do in Node.

use base64::{engine::general_purpose::STANDARD, Engine as _};
use rquickjs::{
    function::Opt, object::Property, Constructor, Ctx, Error, Function, Object, Result, String as JsString, Value,
};

use crate::js::text::{code_units, from_base64, to_js_string};

fn base64_input<'js>(ctx: &Ctx<'js>, input: Option<Value<'js>>) -> Result<JsString<'js>> {
    if input.is_none() {
        return Err(web_text_error(ctx, "TypeError", "ERR_MISSING_ARGS", "The \"input\" argument must be specified"));
    }
    to_js_string(ctx, input)
}

fn web_text_error<'js>(ctx: &Ctx<'js>, name: &str, code: impl rquickjs::IntoJs<'js>, message: &str) -> Error {
    let result = (|| {
        let ctor: Constructor = ctx.globals().get(if name == "TypeError" { "TypeError" } else { "Error" })?;
        let error: Object = ctor.construct((message,))?;
        error.prop("name", Property::from(name).configurable())?;
        error.set("code", code)?;
        Ok::<_, Error>(error)
    })();
    result.map_or_else(|error| error, |error| ctx.throw(error.into_value()))
}

fn btoa<'js>(ctx: Ctx<'js>, Opt(input): Opt<Value<'js>>) -> Result<String> {
    let units = code_units(base64_input(&ctx, input)?)?;
    let bytes = units
        .into_iter()
        .map(u8::try_from)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| web_text_error(&ctx, "InvalidCharacterError", 5, "Invalid character"))?;
    Ok(STANDARD.encode(bytes))
}

fn atob<'js>(ctx: Ctx<'js>, Opt(input): Opt<Value<'js>>) -> Result<String> {
    let units = code_units(base64_input(&ctx, input)?)?;
    let invalid = || web_text_error(&ctx, "InvalidCharacterError", 5, "Invalid character");
    let mut bytes =
        units.into_iter().map(u8::try_from).collect::<std::result::Result<Vec<_>, _>>().map_err(|_| invalid())?;
    bytes.retain(|byte| !matches!(byte, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '));
    if bytes.len() % 4 == 0 {
        for _ in 0..2 {
            if bytes.last() == Some(&b'=') {
                bytes.pop();
            }
        }
    }
    if !bytes.iter().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/')) {
        return Err(invalid());
    }
    if bytes.len() % 4 == 1 {
        return Err(web_text_error(
            &ctx,
            "InvalidCharacterError",
            5,
            "The string to be decoded is not correctly encoded.",
        ));
    }
    let alphabet = std::str::from_utf8(&bytes).expect("validated ASCII");
    let text = JsString::from_str(ctx, alphabet)?;
    Ok(from_base64(&text)?.into_iter().map(char::from).collect())
}

pub(crate) fn register<'js>(ctx: &Ctx<'js>) -> Result<()> {
    ctx.eval::<(), _>(include_str!("builtins.js"))?;
    let global = ctx.globals();
    crate::js::Intrinsics::capture(ctx)?;
    global.set("btoa", Function::new(ctx.clone(), btoa)?.with_name("btoa")?.with_length(1)?)?;
    global.set("atob", Function::new(ctx.clone(), atob)?.with_name("atob")?.with_length(1)?)
}
