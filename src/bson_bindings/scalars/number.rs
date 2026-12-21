use std::sync::LazyLock;

use regex::Regex;
use rquickjs::{
    function::{Rest, This},
    Coerced, Ctx, Error, Function, Object, Result, Value,
};

use super::super::{
    argument, bson_error, call, class, constructor, describe, js_string, method, option, show, static_method, tagged,
};

fn numeric<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, int: bool) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let number: Object = ctx.globals().get("Number")?;
    let value = if value.as_object().is_some_and(|object| object.is_instance_of(number)) {
        call(value.as_object().expect("number object"), "valueOf", ())?
    } else {
        value
    };
    let value: Coerced<f64> = value.get()?;
    let value = Value::new_float(ctx.clone(), value.0);
    if int {
        tagged(&ctx, "value", value.get::<Coerced<i32>>()?.0)
    } else {
        tagged(&ctx, "value", value)
    }
}

pub(super) fn number_value<'js>(This(object): This<Object<'js>>) -> Result<Value<'js>> {
    value(&object)
}

fn number_to_string<'js>(This(object): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = object.ctx();
    let number: Object = ctx.globals().get("Number")?;
    let prototype: Object = number.get("prototype")?;
    let to_string: Function = prototype.get("toString")?;
    to_string.call((This(value::<Value>(&object)?), argument(ctx, &args, 0)))
}

fn number_from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, int: bool) -> Result<Object<'js>> {
    static INTEGER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?[0-9]+$").unwrap());
    let input = js_string(&ctx, argument(&ctx, &args, 0))?;
    let text = input.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}');
    let kind = if int { "Int32" } else { "Double" };
    if int && !INTEGER.is_match(text) {
        return Err(bson_error(&ctx, format!("Input: '{input}' is not a valid Int32 string")));
    }
    let number: Function = ctx.globals().get("Number")?;
    let value: f64 = number.call((text,))?;
    if int && !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value) {
        return Err(bson_error(
            &ctx,
            format!("Input: '{input}' is smaller than the minimum value for Int32 or larger than the maximum"),
        ));
    }
    if !int && (text.is_empty() || value.is_nan() && text != "NaN") {
        return Err(bson_error(&ctx, format!("Input: '{input}' is not a valid Double string")));
    }
    constructor(&ctx, kind)?.construct((Value::new_float(ctx, value),))
}

fn number_extended_json<'js>(
    This(object): This<Object<'js>>,
    Rest(args): Rest<Value<'js>>,
    int: bool,
) -> Result<Value<'js>> {
    let ctx = object.ctx();
    let opts = argument(ctx, &args, 0);
    let value: Value = value(&object)?;
    let n = value.get::<Coerced<f64>>()?.0;
    if option(&opts, "legacy")? || option(&opts, "relaxed")? && (int || n.is_finite()) {
        return Ok(value);
    }
    let text = if !int && n == 0.0 && n.is_sign_negative() {
        "-0.0".to_owned()
    } else if !int && n.fract() == 0.0 {
        let proto: Object = ctx.globals().get::<_, Object>("Number")?.get("prototype")?;
        proto.get::<_, Function>("toFixed")?.call((This(value), 1))?
    } else {
        value.get::<Coerced<String>>()?.0
    };
    tagged(ctx, if int { "$numberInt" } else { "$numberDouble" }, text).map(Object::into_value)
}

pub(super) fn register<'js>(bson: &Object<'js>) -> Result<()> {
    for (name, int) in [("Int32", true), ("Double", false)] {
        let proto = Object::new(bson.ctx().clone())?;
        let ctor = class(bson, name, 1, proto.clone(), move |ctx, args| numeric(ctx, args, int))?;
        describe(&proto, name, move |This(object): This<Object<'js>>, Rest(args)| {
            let ctx = object.ctx();
            let value: Value = value(&object)?;
            let shown = show(ctx, value, &argument(ctx, &args, 1))?;
            Ok::<_, Error>(format!("{name}({shown})"))
        })?;
        method(&proto, "valueOf", 0, number_value)?;
        method(&proto, "toJSON", 0, number_value)?;
        method(&proto, "toString", 1, number_to_string)?;
        method(&proto, "toExtendedJSON", 1, move |this, args| number_extended_json(this, args, int))?;
        static_method(&ctor, "fromString", 1, move |ctx, args| number_from_string(ctx, args, int))?;
    }
    Ok(())
}

pub(crate) fn value<'js, T: rquickjs::FromJs<'js>>(object: &Object<'js>) -> Result<T> {
    object.get("value")
}
