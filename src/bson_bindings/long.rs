//! BSON Long and Timestamp values.

use rquickjs::{
    function::{Rest, This},
    object::{Accessor, Property},
    BigInt, Coerced, Ctx, Error, Exception, Function, Object, Result, Value,
};

use super::{
    argument, bson_error, call, class, constructor, describe, js_string, method, nullish, option, show, static_method,
    tagged,
};

#[derive(Clone, Copy)]
struct Long {
    bits: u64,
    unsigned: bool,
}

impl Long {
    fn new(low: i32, high: i32, unsigned: bool) -> Self {
        Self { bits: (u64::from(high as u32) << 32) | u64::from(low as u32), unsigned }
    }

    fn read(value: &Object<'_>) -> Result<Self> {
        let ctx = value.ctx();
        let read = |key| -> Result<i32> {
            let value: Value = value.get(key)?;
            if let Some(value) = value.as_int() {
                return Ok(value);
            }
            Ok(ctx.globals().get::<_, Function>("BigInt")?.call::<_, BigInt>((value,))?.to_i64()? as i32)
        };
        Ok(Self::new(read("low")?, read("high")?, value.get::<_, Coerced<bool>>("unsigned")?.0))
    }

    fn integer(self) -> i128 {
        if self.unsigned {
            i128::from(self.bits)
        } else {
            i128::from(self.bits as i64)
        }
    }

    fn bigint(self, ctx: Ctx<'_>) -> Result<BigInt<'_>> {
        if self.unsigned {
            BigInt::from_u64(ctx, self.bits)
        } else {
            BigInt::from_i64(ctx, self.bits as i64)
        }
    }

    fn object<'js>(self, ctx: &Ctx<'js>) -> Result<Object<'js>> {
        constructor(ctx, "Long")?.construct((self.bits as i32, (self.bits >> 32) as i32, self.unsigned))
    }

    fn properties(self, ctx: Ctx<'_>) -> Result<Object<'_>> {
        let out = Object::new(ctx)?;
        out.set("high", (self.bits >> 32) as i32)?;
        out.set("low", self.bits as i32)?;
        out.set("unsigned", self.unsigned)?;
        Ok(out)
    }
}

fn is_long(value: &Value<'_>) -> Result<bool> {
    if let Some(object) = value.as_object().filter(|_| !value.is_function()) {
        Ok(object.get::<_, Value>("__isLong__")?.as_bool() == Some(true))
    } else {
        Ok(false)
    }
}

fn new_long<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let low = argument(&ctx, &args, 0);
    let high = argument(&ctx, &args, 1);
    let unsigned = argument(&ctx, &args, 2);
    if low.is_big_int() || low.is_string() {
        let ctor = constructor(&ctx, "Long")?.into_inner().into_inner();
        let method = if low.is_big_int() { "fromBigInt" } else { "fromString" };
        let value: Object = call(&ctor, method, (low, high.get::<Coerced<bool>>()?.0))?;
        return Long::read(&value)?.properties(ctx);
    }
    Long::new(low.get::<Coerced<i32>>()?.0, high.get::<Coerced<i32>>()?.0, unsigned.get::<Coerced<bool>>()?.0)
        .properties(ctx)
}

fn from_bits<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    constructor(&ctx, "Long")?.construct((argument(&ctx, &args, 0), argument(&ctx, &args, 1), argument(&ctx, &args, 2)))
}

fn from_int<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0).get::<Coerced<i32>>()?.0;
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    Long { bits: (value as i64) as u64, unsigned }.object(&ctx)
}

fn from_number<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    const I64_LIMIT: f64 = 9_223_372_036_854_775_808.0;
    const U64_LIMIT: f64 = 18_446_744_073_709_551_616.0;
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    let n = value.get::<Coerced<f64>>()?.0;
    let static_value = if value.as_number().is_some_and(f64::is_nan) {
        Some(if unsigned { "UZERO" } else { "ZERO" })
    } else if unsigned && n < 0.0 {
        Some("UZERO")
    } else if unsigned && n >= U64_LIMIT {
        Some("MAX_UNSIGNED_VALUE")
    } else if !unsigned && n <= -I64_LIMIT {
        Some("MIN_VALUE")
    } else if !unsigned && n + 1.0 >= I64_LIMIT {
        Some("MAX_VALUE")
    } else {
        None
    };
    if let Some(name) = static_value {
        return constructor(&ctx, "Long")?.get(name);
    }
    if n.is_nan() {
        // Math.trunc() followed by BigInt() reports conversion failures the
        // same way as other callers of the built-in.
        ctx.globals().get::<_, Function>("BigInt")?.call::<_, Value>((n,))?;
    }
    let bits = if unsigned { n as u64 } else { (n as i64) as u64 };
    Long { bits, unsigned }.object(&ctx)
}

fn from_bigint<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    let value: BigInt = ctx.globals().get::<_, Function>("BigInt")?.call((value,))?;
    Long { bits: value.to_i64()? as u64, unsigned }.object(&ctx)
}

fn from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let text = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1);
    let (radix, unsigned) = if unsigned.is_number() {
        (unsigned, false)
    } else {
        (argument(&ctx, &args, 2), unsigned.get::<Coerced<bool>>()?.0)
    };
    let radix = if radix.get::<Coerced<bool>>()?.0 { radix.get::<Coerced<f64>>()?.0 } else { 10.0 };
    if !(2.0..=36.0).contains(&radix) {
        return Err(bson_error(&ctx, "radix"));
    }
    let text = js_string(&ctx, text)?;
    if text.is_empty() {
        return Err(bson_error(&ctx, "empty string"));
    }
    if matches!(text.as_str(), "NaN" | "Infinity" | "+Infinity" | "-Infinity") {
        return constructor(&ctx, "Long")?.get(if unsigned { "UZERO" } else { "ZERO" });
    }
    if text.find('-').is_some_and(|index| index > 0) {
        return Err(bson_error(&ctx, "interior hyphen"));
    }
    if radix.fract() != 0.0 {
        ctx.globals().get::<_, Function>("BigInt")?.call::<_, Value>((radix,))?;
    }
    let negative = text.starts_with('-');
    let digits = text.strip_prefix(['-', '+']).unwrap_or(&text);
    let radix = radix as u32;
    let mut bits = 0u64;
    for digit in digits.chars() {
        let Some(digit) = digit.to_digit(radix) else { break };
        bits = bits.wrapping_mul(u64::from(radix)).wrapping_add(u64::from(digit));
    }
    Long { bits: if negative { bits.wrapping_neg() } else { bits }, unsigned }.object(&ctx)
}

fn from_value<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1);
    let ctor = constructor(&ctx, "Long")?;
    if value.is_number() || value.is_big_int() || value.is_string() {
        let method = if value.is_number() {
            "fromNumber"
        } else if value.is_big_int() {
            "fromBigInt"
        } else {
            "fromString"
        };
        return call(ctor.as_inner().as_inner(), method, (value, unsigned));
    }
    if nullish(&value) {
        return Err(Exception::throw_type(&ctx, "Cannot read properties of null or undefined"));
    }
    let object: Object = ctx.globals().get::<_, Function>("Object")?.call((value,))?;
    let unsigned = if unsigned.is_bool() { unsigned } else { object.get("unsigned")? };
    ctor.construct((object.get::<_, Value>("low")?, object.get::<_, Value>("high")?, unsigned))
}

fn from_string_strict<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let Some(text) = input.as_string() else {
        let message = if nullish(&input) {
            let value = if input.is_null() { "null" } else { "undefined" };
            format!("Cannot read properties of {value} (reading 'trim')")
        } else {
            "e.trim is not a function".into()
        };
        return Err(Exception::throw_type(&ctx, &message));
    };
    let text = text.to_string()?;
    let option = argument(&ctx, &args, 1);
    let (radix, unsigned) =
        if option.is_number() { (option, false) } else { (argument(&ctx, &args, 2), option.get::<Coerced<bool>>()?.0) };
    let radix = if nullish(&radix) { 10.0 } else { radix.get::<Coerced<f64>>()?.0 };
    if text.trim_matches(|ch: char| (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{feff}') != text {
        return Err(bson_error(&ctx, format!("Input: '{text}' contains leading and/or trailing whitespace")));
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
    if digits.is_empty() || !digits.chars().all(|digit| digit.to_digit(36).is_some_and(|d| f64::from(d) < radix)) {
        return Err(bson_error(&ctx, format!("Input: '{text}' contains invalid characters for radix: {radix}")));
    }
    if !(2.0..=36.0).contains(&radix) || radix.fract() != 0.0 {
        return Err(bson_error(&ctx, "radix"));
    }
    let bits = if unsigned {
        u64::from_str_radix(text.as_str(), radix as u32).ok()
    } else {
        i64::from_str_radix(text.as_str(), radix as u32).ok().map(|number| number as u64)
    };
    let Some(bits) = bits.filter(|bits| *bits != 0 || !text.starts_with('-')) else {
        let kind = if unsigned { "an unsigned" } else { "a signed" };
        return Err(bson_error(
            &ctx,
            format!("Input: {text} is not representable as {kind} 64-bit Long with radix: {radix}"),
        ));
    };
    Long { bits, unsigned }.object(&ctx)
}

fn from_bytes<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let little_endian = argument(&ctx, &args, 2).get::<Coerced<bool>>()?.0;
    from_ordered_bytes(ctx, args, little_endian)
}

fn from_ordered_bytes<'js>(ctx: Ctx<'js>, args: Vec<Value<'js>>, little_endian: bool) -> Result<Object<'js>> {
    let bytes: Object = argument(&ctx, &args, 0).get()?;
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    // Each half uses JS's signed 32-bit bitwise operators independently.
    let mut words = [0; 2];
    for (word, bits) in words.iter_mut().enumerate() {
        for byte in 0..4 {
            let value = bytes.get::<_, Coerced<i32>>((word * 4 + byte) as u32)?.0;
            *bits |= value << (if little_endian { byte } else { 3 - byte } * 8);
        }
    }
    let (low, high) = if little_endian { (words[0], words[1]) } else { (words[1], words[0]) };
    Long::new(low, high, unsigned).object(&ctx)
}

fn long_string<'js>(This(value): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = value.ctx();
    let radix = argument(ctx, &args, 0);
    let radix = if radix.get::<Coerced<bool>>()?.0 { radix } else { Value::new_int(ctx.clone(), 10) };
    let prototype: Object = ctx.globals().get::<_, Object>("BigInt")?.get("prototype")?;
    let to_string: Function = prototype.get("toString")?;
    to_string.call((This(Long::read(&value)?.bigint(ctx.clone())?), radix))
}

fn bytes<'js>(object: Object<'js>, little_endian: bool) -> Result<Vec<u8>> {
    let bits = Long::read(&object)?.bits;
    Ok(if little_endian { bits.to_le_bytes() } else { bits.to_be_bytes() }.to_vec())
}

#[derive(Clone, Copy)]
enum Operation {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    And,
    Or,
    Xor,
}

fn operand<'js>(value: &Object<'js>, args: &[Value<'js>], left: Long) -> Result<Long> {
    let ctx = value.ctx();
    let ctor = constructor(ctx, "Long")?;
    let right: Object = call(ctor.as_inner().as_inner(), "fromValue", (argument(ctx, args, 0), left.unsigned))?;
    Long::read(&right)
}

fn arithmetic<'js>(value: Object<'js>, Rest(args): Rest<Value<'js>>, op: Operation) -> Result<Object<'js>> {
    let left = Long::read(&value)?;
    let right = operand(&value, &args, left)?.integer();
    let number = left.integer();
    if right == 0 && matches!(op, Operation::Divide | Operation::Modulo) {
        return Err(bson_error(value.ctx(), "division by zero"));
    }
    let bits = match op {
        Operation::Add => number + right,
        Operation::Subtract => number - right,
        Operation::Multiply => number.wrapping_mul(right),
        Operation::Divide => number / right,
        Operation::Modulo => number % right,
        Operation::And => number & right,
        Operation::Or => number | right,
        Operation::Xor => number ^ right,
    } as u64;
    Long { bits, ..left }.object(value.ctx())
}

fn shift<'js>(value: Object<'js>, Rest(args): Rest<Value<'js>>, kind: u8) -> Result<Object<'js>> {
    let mut distance = argument(value.ctx(), &args, 0);
    if is_long(&distance)? {
        distance = call(distance.as_object().expect("Long is an object"), "toInt", ())?;
    }
    let distance = distance.get::<Coerced<i32>>()?.0 & 63;
    let value_bits = Long::read(&value)?;
    let bits = match kind {
        0 => value_bits.bits << distance,
        1 => ((value_bits.bits as i64) >> distance) as u64,
        _ => value_bits.bits >> distance,
    };
    Long { bits, ..value_bits }.object(value.ctx())
}

fn compare<'js>(value: &Object<'js>, args: &[Value<'js>]) -> Result<i32> {
    let left = Long::read(value)?;
    let right = operand(value, args, left)?;
    Ok(left.integer().cmp(&right.integer()) as i32)
}

fn equals<'js>(This(value): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<bool> {
    let left = Long::read(&value)?;
    let right = operand(&value, &args, left)?;
    Ok(left.bits == right.bits && (left.unsigned == right.unsigned || left.bits >> 63 == 0))
}

fn cast<'js>(value: Object<'js>, unsigned: bool) -> Result<Object<'js>> {
    let long = Long::read(&value)?;
    if long.unsigned == unsigned {
        Ok(value)
    } else {
        Long { unsigned, ..long }.object(value.ctx())
    }
}

pub fn register_long<'js>(bson: &Object<'js>) -> Result<Object<'js>> {
    let ctx = bson.ctx();
    let proto = Object::new(ctx.clone())?;
    let ctor = class(bson, "Long", 0, proto.clone(), new_long)?;
    describe(&proto, "Long", |This(value): This<Object<'js>>, Rest(args)| {
        let ctx = value.ctx();
        let text: Value = call(&value, "toString", ())?;
        let text = show(ctx, text, &argument(ctx, &args, 1))?;
        let unsigned = value.get::<_, Coerced<bool>>("unsigned")?.0;
        Ok::<_, Error>(format!("Long({text}{})", if unsigned { ", true" } else { "" }))
    })?;
    proto.prop("__isLong__", Property::from(true))?;
    static_method(&ctor, "isLong", 1, |ctx: Ctx<'js>, Rest(args)| is_long(&argument(&ctx, &args, 0)))?;
    static_method(&ctor, "fromBits", 3, from_bits)?;
    static_method(&ctor, "fromInt", 2, from_int)?;
    static_method(&ctor, "fromNumber", 2, from_number)?;
    static_method(&ctor, "fromBigInt", 2, from_bigint)?;
    static_method(&ctor, "fromString", 3, from_string)?;
    static_method(&ctor, "fromStringStrict", 3, from_string_strict)?;
    static_method(&ctor, "fromValue", 2, from_value)?;
    static_method(&ctor, "fromBytes", 3, from_bytes)?;
    static_method(&ctor, "fromBytesLE", 2, |ctx, Rest(args)| from_ordered_bytes(ctx, args, true))?;
    static_method(&ctor, "fromBytesBE", 2, |ctx, Rest(args)| from_ordered_bytes(ctx, args, false))?;
    for (name, op) in [
        ("add", Operation::Add),
        ("subtract", Operation::Subtract),
        ("multiply", Operation::Multiply),
        ("divide", Operation::Divide),
        ("modulo", Operation::Modulo),
        ("and", Operation::And),
        ("or", Operation::Or),
        ("xor", Operation::Xor),
    ] {
        method(&proto, name, 1, move |This(value), args| arithmetic(value, args, op))?;
    }
    method(&proto, "not", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        Long { bits: !long.bits, ..long }.object(value.ctx())
    })?;
    method(&proto, "negate", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        Long { bits: long.bits.wrapping_neg(), ..long }.object(value.ctx())
    })?;
    for (kind, name) in ["shiftLeft", "shiftRight", "shiftRightUnsigned"].into_iter().enumerate() {
        method(&proto, name, 1, move |This(value), args| shift(value, args, kind as u8))?;
    }
    method(&proto, "compare", 1, |This(value): This<Object<'js>>, Rest(args)| compare(&value, &args))?;
    method(&proto, "equals", 1, equals)?;
    method(&proto, "notEquals", 1, |This(value): This<Object<'js>>, Rest(args)| {
        Ok::<_, Error>(!call::<bool>(&value, "equals", (argument(value.ctx(), &args, 0),))?)
    })?;
    for (name, cmp) in
        [("greaterThan", (1, 1)), ("greaterThanOrEqual", (0, 1)), ("lessThan", (-1, -1)), ("lessThanOrEqual", (-1, 0))]
    {
        method(&proto, name, 1, move |This(value): This<Object<'js>>, Rest(args)| {
            let order = compare(&value, &args)?;
            Ok::<_, Error>((cmp.0..=cmp.1).contains(&order))
        })?;
    }
    let is_zero = |x: Long| x.bits == 0;
    let is_negative = |x: Long| x.integer() < 0;
    let is_positive = |x: Long| x.integer() >= 0;
    let is_odd = |x: Long| x.bits & 1 == 1;
    let is_even = |x: Long| x.bits & 1 == 0;
    type LongPredicate = fn(Long) -> bool;
    let checks: [(&str, LongPredicate); 5] = [
        ("isZero", is_zero),
        ("isNegative", is_negative),
        ("isPositive", is_positive),
        ("isOdd", is_odd),
        ("isEven", is_even),
    ];
    for (name, check) in checks {
        method(&proto, name, 0, move |This(value): This<Object<'js>>| Long::read(&value).map(check))?;
    }
    for (name, field, unsigned) in [
        ("getHighBits", "high", false),
        ("getHighBitsUnsigned", "high", true),
        ("getLowBits", "low", false),
        ("getLowBitsUnsigned", "low", true),
    ] {
        method(&proto, name, 0, move |This(value): This<Object<'js>>| -> Result<Value<'js>> {
            let field: Value = value.get(field)?;
            if unsigned {
                Ok(Value::new_number(value.ctx().clone(), f64::from(field.get::<Coerced<i32>>()?.0 as u32)))
            } else {
                Ok(field)
            }
        })?;
    }
    method(&proto, "getNumBitsAbs", 0, |This(value): This<Object<'js>>| {
        let bits = Long::read(&value)?.integer().unsigned_abs();
        Ok::<_, Error>((128 - bits.leading_zeros()).max(1))
    })?;
    method(&proto, "toInt", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        let low = if long.unsigned { f64::from(long.bits as u32) } else { f64::from(long.bits as i32) };
        Ok::<_, Error>(low)
    })?;
    method(&proto, "toNumber", 0, |This(value): This<Object<'js>>| {
        Ok::<_, Error>(Long::read(&value)?.integer() as f64)
    })?;
    method(&proto, "toBigInt", 0, |This(value): This<Object<'js>>| Long::read(&value)?.bigint(value.ctx().clone()))?;
    method(&proto, "toSigned", 0, |This(value)| cast(value, false))?;
    method(&proto, "toUnsigned", 0, |This(value)| cast(value, true))?;
    method(&proto, "toBytes", 1, |This(value): This<Object<'js>>, Rest(args)| {
        let little = argument(value.ctx(), &args, 0).get::<Coerced<bool>>()?.0;
        bytes(value, little)
    })?;
    method(&proto, "toBytesLE", 0, |This(value): This<Object<'js>>| call::<Value>(&value, "toBytes", (true,)))?;
    method(&proto, "toBytesBE", 0, |This(value): This<Object<'js>>| call::<Value>(&value, "toBytes", (false,)))?;
    method(&proto, "toString", 1, long_string)?;
    method(&proto, "toExtendedJSON", 1, |This(value): This<Object<'js>>, Rest(args)| {
        let ctx = value.ctx();
        if option(&argument(ctx, &args, 0), "relaxed")? {
            return call::<Value>(&value, "toNumber", ());
        }
        let text: Value = call(&value, "toString", ())?;
        tagged(ctx, "$numberLong", text).map(Object::into_value)
    })?;
    for (alias, target) in [
        ("sub", "subtract"),
        ("mul", "multiply"),
        ("div", "divide"),
        ("mod", "modulo"),
        ("rem", "modulo"),
        ("neg", "negate"),
        ("shl", "shiftLeft"),
        ("shr", "shiftRight"),
        ("shru", "shiftRightUnsigned"),
        ("shr_u", "shiftRightUnsigned"),
        ("comp", "compare"),
        ("eq", "equals"),
        ("neq", "notEquals"),
        ("ne", "notEquals"),
        ("gt", "greaterThan"),
        ("gte", "greaterThanOrEqual"),
        ("ge", "greaterThanOrEqual"),
        ("lt", "lessThan"),
        ("lte", "lessThanOrEqual"),
        ("le", "lessThanOrEqual"),
        ("eqz", "isZero"),
    ] {
        proto.prop(alias, Property::from(proto.get::<_, Function>(target)?).writable().configurable())?;
    }
    for (name, bits, unsigned) in [
        ("ZERO", 0, false),
        ("UZERO", 0, true),
        ("ONE", 1, false),
        ("UONE", 1, true),
        ("NEG_ONE", u64::MAX, false),
        ("MAX_VALUE", i64::MAX as u64, false),
        ("MAX_UNSIGNED_VALUE", u64::MAX, true),
        ("MIN_VALUE", i64::MIN as u64, false),
        ("TWO_PWR_24", 1 << 24, false),
    ] {
        ctor.set(name, Long { bits, unsigned }.object(ctx)?)?;
    }
    Ok(ctor)
}

fn timestamp_part<'js>(ctx: &Ctx<'js>, value: Value<'js>, name: &str) -> Result<i32> {
    let number: Function = ctx.globals().get("Number")?;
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
    Ok(part as u32 as i32)
}

fn timestamp<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let bits = if nullish(&value) {
        0
    } else if let Some(value) = value.as_big_int() {
        value.clone().to_i64()? as u64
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

pub fn register_timestamp<'js>(bson: &Object<'js>, long: &Object<'js>) -> Result<()> {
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
        let parts = tagged(&ctx, "i", f64::from(argument(&ctx, &args, 0).get::<Coerced<i32>>()?.0 as u32))?;
        parts.set("t", f64::from(argument(&ctx, &args, 1).get::<Coerced<i32>>()?.0 as u32))?;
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
    Ok(f64::from(value.get::<_, Coerced<i32>>(field)?.0 as u32))
}

#[cfg(test)]
mod tests {
    use crate::engine::{eval_user, Engine};

    #[test]
    fn timestamp_preserves_unsigned_components() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let result = eval_user(
                &ctx,
                r#"const ts = Timestamp.fromBits(-1, -2);
                   ts.t === 4294967294 && ts.i === 4294967295 && EJSON.stringify(ts) ===
                      '{"$timestamp":{"t":4294967294,"i":4294967295}}'"#,
                "<test>",
            )
            .unwrap();
            assert_eq!(result.as_bool(), Some(true));
        });
    }
}
