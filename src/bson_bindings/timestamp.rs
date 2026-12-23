//! BSON timestamps with unsigned time and increment words.

use mongodb::bson::Timestamp;
use rquickjs::{
    function::{Rest, This},
    object::Accessor,
    Coerced, Ctx, Error, Function, Object, Result, Value,
};

use super::{
    argument, bson_error, call, class, constructor, describe,
    long::{is_long, wire_words, Long},
    method, nullish, show, static_method, tagged,
};
use crate::js::{number::to_u32, Builtin};

pub(crate) fn to_bson(value: &Object<'_>) -> Result<Timestamp> {
    let (low, high) = wire_words(value)?;
    Ok(Timestamp { time: high.cast_unsigned(), increment: low.cast_unsigned() })
}

pub(crate) fn from_bson<'js>(ctx: &Ctx<'js>, value: Timestamp) -> Result<Value<'js>> {
    from_parts(ctx, f64::from(value.time), f64::from(value.increment))
}

pub(crate) fn from_parts<'js>(
    ctx: &Ctx<'js>,
    time: impl rquickjs::IntoJs<'js>,
    increment: impl rquickjs::IntoJs<'js>,
) -> Result<Value<'js>> {
    let parts = tagged(ctx, "t", time)?;
    parts.set("i", increment)?;
    constructor(ctx, "Timestamp")?.construct((parts,))
}

fn timestamp_part<'js>(ctx: &Ctx<'js>, value: Value<'js>, name: &str) -> Result<i32> {
    if value.is_null() {
        return Err(crate::errors::nullish_property(&value, "_bsontype"));
    }
    let number: Function = Builtin::Number.get(ctx)?;
    let part: f64 = number.call((value.clone(),))?;
    if !value.is_number() {
        let int = value
            .as_object()
            .and_then(|object| object.get::<_, Value>("_bsontype").ok())
            .and_then(|tag| tag.as_string().and_then(|tag| tag.to_string().ok()))
            .as_deref()
            == Some("Int32");
        if !int {
            return Err(bson_error(
                ctx,
                format!("Timestamp constructed from {{ t, i }} must provide {name} as a number"),
            ));
        }
    }
    if part < 0.0 || part.is_nan() {
        return Err(bson_error(ctx, format!("Timestamp constructed from {{ t, i }} must provide a positive {name}")));
    }
    if part > f64::from(u32::MAX) {
        return Err(bson_error(
            ctx,
            format!("Timestamp constructed from {{ t, i }} must provide {name} equal or less than uint32 max"),
        ));
    }
    Ok(to_u32(part).cast_signed())
}

fn timestamp<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let bits = if nullish(&value) {
        0
    } else if let Some(value) = value.as_big_int() {
        value.clone().to_i64()?.cast_unsigned()
    } else if is_long(&value)? {
        Long::read(value.as_object().expect("Long is an object"))?.bits
    } else if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
        if !(object.contains_key("t")? && object.contains_key("i")?) {
            return Err(bson_error(
                &ctx,
                "A Timestamp can only be constructed with: bigint, Long, or { t: number; i: number }",
            ));
        }
        let t = timestamp_part(&ctx, object.get("t")?, "t")?;
        let i = timestamp_part(&ctx, object.get("i")?, "i")?;
        Long::new(i, t, true).bits
    } else {
        return Err(bson_error(
            &ctx,
            "A Timestamp can only be constructed with: bigint, Long, or { t: number; i: number }",
        ));
    };
    Long { bits, unsigned: true }.properties(ctx)
}

pub(super) fn register<'js>(bson: &Object<'js>, long: &Object<'js>) -> Result<()> {
    let ctx = bson.ctx();
    let parent: Object = long.get("prototype")?;
    let proto = Object::new_proto(ctx.clone(), Some(&parent))?;
    let ctor = class(bson, "Timestamp", 2, proto.clone(), timestamp)?;
    describe(&proto, "Timestamp", |This(value): This<Object<'js>>, Rest(args)| {
        let ctx = value.ctx();
        let opts = argument(ctx, &args, 1);
        let t = show(ctx, unsigned_part(&value, "high")?, &opts)?;
        let i = show(ctx, unsigned_part(&value, "low")?, &opts)?;
        Ok::<_, Error>(format!("Timestamp({{ t: {t}, i: {i} }})"))
    })?;
    for (key, field) in [("t", "high"), ("i", "low")] {
        proto.prop(
            key,
            Accessor::from(move |This(value): This<Object<'js>>| unsigned_part(&value, field)).configurable(),
        )?;
    }
    method(&proto, "toJSON", 0, |This(value): This<Object<'js>>| {
        let string: Value = call(&value, "toString", ())?;
        tagged(value.ctx(), "$timestamp", string)
    })?;
    method(&proto, "toExtendedJSON", 0, |This(value): This<Object<'js>>| {
        let parts = tagged(value.ctx(), "t", unsigned_part(&value, "high")?)?;
        parts.set("i", unsigned_part(&value, "low")?)?;
        tagged(value.ctx(), "$timestamp", parts)
    })?;
    static_method(&ctor, "fromBits", 2, |ctx: Ctx<'js>, Rest(args)| {
        let parts = tagged(&ctx, "i", argument(&ctx, &args, 0))?;
        parts.set("t", argument(&ctx, &args, 1))?;
        constructor(&ctx, "Timestamp")?.construct::<_, Object>((parts,))
    })?;
    for (name, length) in [("fromInt", 1), ("fromNumber", 1), ("fromString", 2)] {
        static_method(&ctor, name, length, move |ctx: Ctx<'js>, Rest(args)| {
            let long = constructor(&ctx, "Long")?;
            let value: Object =
                call(long.as_inner().as_inner(), name, (argument(&ctx, &args, 0), true, argument(&ctx, &args, 1)))?;
            constructor(&ctx, "Timestamp")?.construct::<_, Object>((value,))
        })?;
    }
    ctor.set("MAX_VALUE", long.get::<_, Value>("MAX_UNSIGNED_VALUE")?)
}

fn unsigned_part(value: &Object<'_>, field: &str) -> Result<f64> {
    // rquickjs's IntoJs for unsigned integers can wrap through i32.
    Ok(f64::from(value.get::<_, Coerced<i32>>(field)?.0.cast_unsigned()))
}

#[cfg(test)]
mod tests {
    use crate::{engine::Engine, shell::evaluate::eval_user};

    #[test]
    fn timestamp_preserves_unsigned_components() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"const ts = Timestamp.fromBits(4294967295, 4294967294);
                   ts.t === 4294967294 && ts.i === 4294967295 && EJSON.stringify(ts) ===
                      '{"$timestamp":{"t":4294967294,"i":4294967295}}'"#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.as_bool(), Some(true));
        });
    }
}
