//! Extended JSON conversion for the shell's JavaScript values.

use rquickjs::{function::IntoArgs, Ctx, Function, Object, Result, Value};

use crate::{
    bson_bindings,
    js::{install, js_state, state, Builtin},
};

mod decode;
mod encode;

const INT64_LIMIT: f64 = 9_223_372_036_854_775_808.0;

fn ejson_number_tag(value: f64) -> &'static str {
    if value.fract() == 0.0 && !(value == 0.0 && value.is_sign_negative()) {
        if (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
            return "$numberInt";
        }
        if (-INT64_LIMIT..=INT64_LIMIT).contains(&value) {
            return "$numberLong";
        }
    }
    "$numberDouble"
}

fn construct<'js>(ctx: &Ctx<'js>, name: &str, args: impl IntoArgs<'js>) -> Result<Value<'js>> {
    bson_bindings::constructor(ctx, name)?.construct(args)
}

enum OptionMode {
    Serialize,
    Stringify,
    Parse,
}

fn options<'js>(ctx: &Ctx<'js>, input: Value<'js>, mode: OptionMode) -> Result<Object<'js>> {
    let opts = Object::new(ctx.clone())?;
    opts.set("relaxed", true)?;
    opts.set("legacy", false)?;
    if matches!(mode, OptionMode::Parse) {
        opts.set("useBigInt64", false)?;
    }
    crate::js::assign(ctx, (opts.clone(), input))?;
    if !matches!(mode, OptionMode::Serialize) {
        if let Some(strict) = opts.get::<_, Value>("strict")?.as_bool() {
            opts.set("relaxed", !strict)?;
        }
    }
    Ok(opts)
}

struct EjsonState<'js> {
    api: Object<'js>,
    /// The engine's `JSON.parse`.
    parse_json: Function<'js>,
}

js_state!(EjsonState);

/// The value behind the `EJSON` global.
pub(crate) fn api<'js>(ctx: &Ctx<'js>) -> Object<'js> {
    state::<EjsonState>(ctx).api.clone()
}

pub(crate) fn register(ctx: &Ctx<'_>) -> Result<()> {
    let global = ctx.globals();
    let object: Object = Builtin::Object.get(ctx)?;
    let api = Object::new_proto(ctx.clone(), None)?;
    let json: Object = Builtin::JSON.get(ctx)?;
    api.set("parse", Function::new(ctx.clone(), decode::parse)?.with_name("parse")?.with_length(2)?)?;
    api.set("stringify", Function::new(ctx.clone(), encode::stringify)?.with_name("stringify")?.with_length(4)?)?;
    api.set("serialize", Function::new(ctx.clone(), encode::serialize)?.with_name("serialize")?.with_length(2)?)?;
    api.set("deserialize", Function::new(ctx.clone(), decode::deserialize)?.with_name("deserialize")?.with_length(2)?)?;
    api.set("help", crate::help::help_with_metadata(Object::new(ctx.clone())?)?)?;
    object.get::<_, Function>("freeze")?.call::<_, ()>((api.clone(),))?;
    install(ctx, EjsonState { api: api.clone(), parse_json: json.get("parse")? })?;
    global.set("EJSON", api)
}

#[cfg(test)]
mod tests {
    use crate::{engine::Engine, shell::evaluate::eval_user};

    #[test]
    fn canonical_ejson_preserves_numeric_types_and_signed_bigints() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r"EJSON.stringify({ small: 4, negativeZero: -0, big: 18446744073709551615n }, { strict: true })",
                "<test>",
            )
            .unwrap();
            assert_eq!(
                result.get::<String>().unwrap(),
                r#"{"small":{"$numberInt":"4"},"negativeZero":{"$numberDouble":"-0.0"},"big":{"$numberLong":"-1"}}"#,
            );
            let result =
                eval_user(&ctx, r#"EJSON.parse('{"$numberLong":"-1"}', { useBigInt64: true }) === -1n"#, "<test>")
                    .unwrap();
            assert_eq!(result.as_bool(), Some(true));
        });
    }

    #[test]
    fn circular_paths_preserve_full_property_keys() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let error = eval_user(
                &ctx,
                r#"const cycle = {}; cycle["before\0after"] = cycle; EJSON.stringify(cycle)"#,
                "<test>",
            )
            .unwrap_err();
            let message: String = error.as_object().unwrap().get("message").unwrap();
            assert!(message.contains("(root) -> before\0after\n"));
        });
    }

    #[test]
    fn ejson_rejects_cycles_and_preserves_a_proto_key() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result =
                eval_user(&ctx, r#"EJSON.stringify(EJSON.parse('{"__proto__":{"a":1},"value":2}'))"#, "<test>")
                    .unwrap();
            assert_eq!(result.get::<String>().unwrap(), r#"{"__proto__":{"a":1},"value":2}"#);
            let error =
                eval_user(&ctx, "const cycle = []; cycle.push(cycle); EJSON.serialize(cycle)", "<test>").unwrap_err();
            let error = error.as_object().unwrap();
            assert_eq!(error.get::<_, String>("name").unwrap(), "BSONError");
            assert_eq!(
                error.get::<_, String>("message").unwrap(),
                "Converting circular structure to EJSON:\n    (root) -> index 0\n       \\---------/"
            );
        });
    }
}
