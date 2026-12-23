//! BSON Long construction and arithmetic.

use rquickjs::{
    function::{Rest, This},
    object::Property,
    BigInt, Coerced, Ctx, Error, Exception, Function, Object, Result, Value,
};

use super::{
    argument, bson_error, call, class, constructor, describe, method, nullish, option, show, static_method, tagged,
};
use crate::js::{
    number::{to_i64, to_index, to_u32, to_u64},
    Builtin,
};

#[derive(Clone, Copy)]
pub(super) struct Long {
    pub(super) bits: u64,
    pub(super) unsigned: bool,
}

impl Long {
    pub(super) fn new(low: i32, high: i32, unsigned: bool) -> Self {
        Self { bits: (u64::from(high.cast_unsigned()) << 32) | u64::from(low.cast_unsigned()), unsigned }
    }

    /// The low and high halves.
    fn words(self) -> (i32, i32) {
        let [a, b, c, d, e, f, g, h] = self.bits.to_le_bytes();
        (i32::from_le_bytes([a, b, c, d]), i32::from_le_bytes([e, f, g, h]))
    }

    pub(super) fn read(value: &Object<'_>) -> Result<Self> {
        let ctx = value.ctx();
        let read = |key| -> Result<i32> {
            let value: Value = value.get(key)?;
            if let Some(value) = value.as_int() {
                return Ok(value);
            }
            let value: BigInt = Builtin::BigInt.get::<Function>(ctx)?.call((value,))?;
            Ok(Self { bits: value.to_i64()?.cast_unsigned(), unsigned: false }.words().0)
        };
        Ok(Self::new(read("low")?, read("high")?, value.get::<_, Coerced<bool>>("unsigned")?.0))
    }

    fn integer(self) -> i128 {
        if self.unsigned {
            i128::from(self.bits)
        } else {
            i128::from(self.bits.cast_signed())
        }
    }

    fn bigint(self, ctx: Ctx<'_>) -> Result<BigInt<'_>> {
        if self.unsigned {
            BigInt::from_u64(ctx, self.bits)
        } else {
            BigInt::from_i64(ctx, self.bits.cast_signed())
        }
    }

    fn object<'js>(self, ctx: &Ctx<'js>) -> Result<Object<'js>> {
        let (low, high) = self.words();
        constructor(ctx, "Long")?.construct((low, high, self.unsigned))
    }

    pub(super) fn properties(self, ctx: Ctx<'_>) -> Result<Object<'_>> {
        let out = Object::new(ctx)?;
        let (low, high) = self.words();
        out.set("high", high)?;
        out.set("low", low)?;
        out.set("unsigned", self.unsigned)?;
        Ok(out)
    }
}

pub(super) fn is_long(value: &Value<'_>) -> Result<bool> {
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
    Long { bits: i64::from(value).cast_unsigned(), unsigned }.object(&ctx)
}

fn from_number<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    const I64_LIMIT: f64 = 9_223_372_036_854_775_808.0;
    const U64_LIMIT: f64 = 18_446_744_073_709_551_616.0;
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    let n = value.get::<Coerced<f64>>()?.0;
    let static_value = if n.is_nan() {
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
    let bits = if unsigned { to_u64(n) } else { to_i64(n).cast_unsigned() };
    Long { bits, unsigned }.object(&ctx)
}

fn from_bigint<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    let Some(value) = value.as_big_int() else {
        return Err(Exception::throw_type(&ctx, "Cannot mix BigInt and other types, use explicit conversions"));
    };
    Long { bits: value.clone().to_i64()?.cast_unsigned(), unsigned }.object(&ctx)
}

fn from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let text = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1);
    let (radix, unsigned) = if unsigned.is_number() {
        (unsigned, false)
    } else {
        (argument(&ctx, &args, 2), unsigned.get::<Coerced<bool>>()?.0)
    };
    let radix = if nullish(&radix) { 10.0 } else { radix.get::<Coerced<f64>>()?.0 };
    if radix < 2.0 || radix > 36.0 {
        return Err(bson_error(&ctx, "radix"));
    }
    let Some(text) = text.as_string() else {
        let message = if nullish(&text) {
            let name = if text.is_null() { "null" } else { "undefined" };
            format!("Cannot read properties of {name} (reading 'length')")
        } else if let Some(object) = text.as_object() {
            if object.get::<_, Value>("length")?.as_number() == Some(0.0) {
                return Err(bson_error(&ctx, "empty string"));
            }
            if text.is_array() { "e.substring is not a function" } else { "e.indexOf is not a function" }.into()
        } else {
            "e.indexOf is not a function".into()
        };
        return Err(Exception::throw_type(&ctx, &message));
    };
    let units = crate::js::text::code_units(text.clone())?;
    let first_digit = units.iter().take_while(|&&unit| unit == u16::from(b'-')).count();
    let digits = &units[first_digit..];
    if digits.is_empty() {
        return Err(bson_error(&ctx, "empty string"));
    }
    if matches!(String::from_utf16_lossy(digits).as_str(), "NaN" | "Infinity" | "+Infinity") {
        return constructor(&ctx, "Long")?.get(if unsigned { "UZERO" } else { "ZERO" });
    }
    if digits.contains(&u16::from(b'-')) {
        return Err(bson_error(&ctx, "interior hyphen"));
    }
    // BSON accumulates eight-code-unit parseInt chunks with 64-bit arithmetic.
    let parse_int: Function = ctx.globals().get("parseInt")?;
    let slice: Function = Builtin::String.get::<Object>(&ctx)?.get::<_, Object>("prototype")?.get("slice")?;
    let mut bits = 0u64;
    for start in (first_digit..units.len()).step_by(8) {
        let end = (start + 8).min(units.len());
        let chunk: Value = slice.call((This(text.clone()), start, end))?;
        let parsed: f64 = parse_int.call((chunk, radix))?;
        let digits = i32::try_from(end - start).expect("a chunk has at most 8 digits");
        let power = to_u64(radix.powi(digits));
        bits = bits.wrapping_mul(power).wrapping_add(to_u64(parsed));
    }
    Long { bits: if first_digit % 2 != 0 { bits.wrapping_neg() } else { bits }, unsigned }.object(&ctx)
}

fn from_value<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let value = argument(&ctx, &args, 0);
    let unsigned = argument(&ctx, &args, 1);
    let ctor = constructor(&ctx, "Long")?;
    if value.is_number() || value.is_string() {
        let method = if value.is_number() { "fromNumber" } else { "fromString" };
        return call(ctor.as_inner().as_inner(), method, (value, unsigned));
    }
    if nullish(&value) {
        return Err(crate::errors::nullish_property(&value, "low"));
    }
    let object: Object = Builtin::Object.get::<Function>(&ctx)?.call((value,))?;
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
        u64::from_str_radix(text.as_str(), to_u32(radix)).ok()
    } else {
        i64::from_str_radix(text.as_str(), to_u32(radix)).ok().map(i64::cast_unsigned)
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
    let input = argument(&ctx, &args, 0);
    if nullish(&input) {
        let name = if input.is_null() { "null" } else { "undefined" };
        let index = if little_endian { 0 } else { 4 };
        return Err(Exception::throw_type(&ctx, &format!("Cannot read properties of {name} (reading '{index}')")));
    }
    let bytes: Object = Builtin::Object.get::<Function>(&ctx)?.call((input,))?;
    let unsigned = argument(&ctx, &args, 1).get::<Coerced<bool>>()?.0;
    // Each half uses JS's signed 32-bit bitwise operators independently.
    let mut words = [0; 2];
    for (word, bits) in words.iter_mut().enumerate() {
        for byte in 0..4 {
            let start = if little_endian { word } else { 1 - word } * 4;
            let value = bytes.get::<_, Coerced<i32>>(to_index(start + byte))?.0;
            *bits |= value << (if little_endian { byte } else { 3 - byte } * 8);
        }
    }
    Long::new(words[0], words[1], unsigned).object(&ctx)
}

fn long_string<'js>(This(value): This<Object<'js>>, Rest(args): Rest<Value<'js>>) -> Result<String> {
    let ctx = value.ctx();
    let radix = argument(ctx, &args, 0);
    let radix = if radix.get::<Coerced<bool>>()?.0 { radix.get::<Coerced<f64>>()?.0 } else { 10.0 };
    if radix < 2.0 || radix > 36.0 {
        return Err(bson_error(ctx, "radix"));
    }
    let number = Long::read(&value)?;
    if number.bits == 0 {
        return Ok("0".to_owned());
    }
    if radix.is_nan() {
        return Err(bson_error(ctx, "division by zero"));
    }
    let prototype: Object = Builtin::BigInt.get::<Object>(ctx)?.get("prototype")?;
    let to_string: Function = prototype.get("toString")?;
    if radix.fract() == 0.0 {
        return to_string.call((This(number.bigint(ctx.clone())?), radix));
    }

    // The BSON Long formatter divides the magnitude into six-digit groups
    // using the fractional power, then renders each group in the integer radix.
    let integer_radix = to_u64(radix);
    let group_radix = to_u64(radix.powi(6));
    let integer = number.integer();
    let mut magnitude = u64::try_from(integer.unsigned_abs()).expect("a Long has 64 bits");
    let mut pieces = Vec::new();
    if integer == i128::from(i64::MIN) {
        let digit: String =
            to_string.call((This(BigInt::from_u64(ctx.clone(), magnitude % integer_radix)?), integer_radix))?;
        pieces.push(digit);
        magnitude /= integer_radix;
    }
    loop {
        let digits: String =
            to_string.call((This(BigInt::from_u64(ctx.clone(), magnitude % group_radix)?), integer_radix))?;
        magnitude /= group_radix;
        if magnitude == 0 {
            pieces.push(digits);
            break;
        }
        pieces.push(format!("{digits:0>6}"));
    }
    let mut text = if integer.is_negative() { "-".to_owned() } else { String::new() };
    text.extend(pieces.into_iter().rev());
    Ok(text)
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
    if matches!(op, Operation::Multiply) && left.bits == 0 {
        return constructor(value.ctx(), "Long")?.get(if left.unsigned { "UZERO" } else { "ZERO" });
    }
    let ctor = constructor(value.ctx(), "Long")?;
    let right: Object = call(ctor.as_inner().as_inner(), "fromValue", (argument(value.ctx(), &args, 0),))?;
    let mut right = Long::read(&right)?;
    if left.unsigned && matches!(op, Operation::Divide | Operation::Modulo) {
        right.unsigned = true;
    }
    let right = right.integer();
    let number = left.integer();
    if right == 0 && matches!(op, Operation::Divide | Operation::Modulo) {
        return Err(bson_error(value.ctx(), "division by zero"));
    }
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "Long arithmetic wraps at 64 bits")]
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

#[derive(Clone, Copy)]
enum Shift {
    Left,
    Right,
    RightUnsigned,
}

fn shift<'js>(value: Object<'js>, Rest(args): Rest<Value<'js>>, kind: Shift) -> Result<Object<'js>> {
    let mut distance = argument(value.ctx(), &args, 0);
    if is_long(&distance)? {
        distance = call(distance.as_object().expect("Long is an object"), "toInt", ())?;
    }
    let distance = distance.get::<Coerced<i32>>()?.0 & 63;
    let value_bits = Long::read(&value)?;
    let bits = match kind {
        Shift::Left => value_bits.bits << distance,
        Shift::Right => (value_bits.bits.cast_signed() >> distance).cast_unsigned(),
        Shift::RightUnsigned => value_bits.bits >> distance,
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

fn register_constructors<'js>(ctor: &Object<'js>) -> Result<()> {
    static_method(ctor, "isLong", 1, |ctx: Ctx<'js>, Rest(args)| is_long(&argument(&ctx, &args, 0)))?;
    static_method(ctor, "fromBits", 3, from_bits)?;
    static_method(ctor, "fromInt", 2, from_int)?;
    static_method(ctor, "fromNumber", 2, from_number)?;
    static_method(ctor, "fromBigInt", 2, from_bigint)?;
    static_method(ctor, "fromString", 3, from_string)?;
    static_method(ctor, "fromStringStrict", 3, from_string_strict)?;
    static_method(ctor, "fromValue", 2, from_value)?;
    static_method(ctor, "fromBytes", 3, from_bytes)?;
    static_method(ctor, "fromBytesLE", 2, |ctx, Rest(args)| from_ordered_bytes(ctx, args, true))?;
    static_method(ctor, "fromBytesBE", 2, |ctx, Rest(args)| from_ordered_bytes(ctx, args, false))?;
    Ok(())
}

/// Arithmetic and bitwise operators.
fn register_operators<'js>(proto: &Object<'js>) -> Result<()> {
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
        method(proto, name, 1, move |This(value), args| arithmetic(value, args, op))?;
    }
    method(proto, "not", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        Long { bits: !long.bits, ..long }.object(value.ctx())
    })?;
    method(proto, "negate", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        Long { bits: long.bits.wrapping_neg(), ..long }.object(value.ctx())
    })?;
    for (name, kind) in
        [("shiftLeft", Shift::Left), ("shiftRight", Shift::Right), ("shiftRightUnsigned", Shift::RightUnsigned)]
    {
        method(proto, name, 1, move |This(value), args| shift(value, args, kind))?;
    }
    Ok(())
}

/// Comparisons and tests of the value.
fn register_comparisons<'js>(proto: &Object<'js>) -> Result<()> {
    method(proto, "compare", 1, |This(value): This<Object<'js>>, Rest(args)| compare(&value, &args))?;
    method(proto, "equals", 1, equals)?;
    method(proto, "notEquals", 1, |This(value): This<Object<'js>>, Rest(args)| {
        Ok::<_, Error>(!call::<bool>(&value, "equals", (argument(value.ctx(), &args, 0),))?)
    })?;
    for (name, cmp) in
        [("greaterThan", (1, 1)), ("greaterThanOrEqual", (0, 1)), ("lessThan", (-1, -1)), ("lessThanOrEqual", (-1, 0))]
    {
        method(proto, name, 1, move |This(value): This<Object<'js>>, Rest(args)| {
            let order = compare(&value, &args)?;
            Ok::<_, Error>((cmp.0..=cmp.1).contains(&order))
        })?;
    }
    type LongPredicate = fn(Long) -> bool;
    let checks: [(&str, LongPredicate); 5] = [
        ("isZero", |long| long.bits == 0),
        ("isNegative", |long| long.integer() < 0),
        ("isPositive", |long| long.integer() >= 0),
        ("isOdd", |long| long.bits & 1 == 1),
        ("isEven", |long| long.bits & 1 == 0),
    ];
    for (name, check) in checks {
        method(proto, name, 0, move |This(value): This<Object<'js>>| Long::read(&value).map(check))?;
    }
    Ok(())
}

/// Reading the value in other forms.
fn register_conversions<'js>(proto: &Object<'js>) -> Result<()> {
    for (name, field, unsigned) in [
        ("getHighBits", "high", false),
        ("getHighBitsUnsigned", "high", true),
        ("getLowBits", "low", false),
        ("getLowBitsUnsigned", "low", true),
    ] {
        method(proto, name, 0, move |This(value): This<Object<'js>>| -> Result<Value<'js>> {
            let field: Value = value.get(field)?;
            if unsigned {
                Ok(Value::new_number(value.ctx().clone(), f64::from(field.get::<Coerced<i32>>()?.0.cast_unsigned())))
            } else {
                Ok(field)
            }
        })?;
    }
    method(proto, "getNumBitsAbs", 0, |This(value): This<Object<'js>>| {
        let bits = Long::read(&value)?.integer().unsigned_abs();
        Ok::<_, Error>((128 - bits.leading_zeros()).max(1))
    })?;
    method(proto, "toInt", 0, |This(value): This<Object<'js>>| {
        let long = Long::read(&value)?;
        let (low, _) = long.words();
        Ok::<_, Error>(if long.unsigned { f64::from(low.cast_unsigned()) } else { f64::from(low) })
    })?;
    method(
        proto,
        "toNumber",
        0,
        |This(value): This<Object<'js>>| Ok::<_, Error>(Long::read(&value)?.integer() as f64),
    )?;
    method(proto, "toBigInt", 0, |This(value): This<Object<'js>>| Long::read(&value)?.bigint(value.ctx().clone()))?;
    method(proto, "toSigned", 0, |This(value)| cast(value, false))?;
    method(proto, "toUnsigned", 0, |This(value)| cast(value, true))?;
    method(proto, "toBytes", 1, |This(value): This<Object<'js>>, Rest(args)| {
        let little = argument(value.ctx(), &args, 0).get::<Coerced<bool>>()?.0;
        bytes(value, little)
    })?;
    method(proto, "toBytesLE", 0, |This(value): This<Object<'js>>| call::<Value>(&value, "toBytes", (true,)))?;
    method(proto, "toBytesBE", 0, |This(value): This<Object<'js>>| call::<Value>(&value, "toBytes", (false,)))?;
    method(proto, "toString", 1, long_string)?;
    method(proto, "toExtendedJSON", 1, |This(value): This<Object<'js>>, Rest(args)| {
        let ctx = value.ctx();
        if option(&argument(ctx, &args, 0), "relaxed")? {
            return call::<Value>(&value, "toNumber", ());
        }
        let text: Value = call(&value, "toString", ())?;
        tagged(ctx, "$numberLong", text).map(Object::into_value)
    })?;
    Ok(())
}

/// The short names of the methods above.
fn register_aliases<'js>(proto: &Object<'js>) -> Result<()> {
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
    Ok(())
}

fn register_constants<'js>(ctor: &Object<'js>) -> Result<()> {
    let ctx = ctor.ctx();
    for (name, bits, unsigned) in [
        ("ZERO", 0, false),
        ("UZERO", 0, true),
        ("ONE", 1, false),
        ("UONE", 1, true),
        ("NEG_ONE", u64::MAX, false),
        ("MAX_VALUE", i64::MAX.cast_unsigned(), false),
        ("MAX_UNSIGNED_VALUE", u64::MAX, true),
        ("MIN_VALUE", i64::MIN.cast_unsigned(), false),
        ("TWO_PWR_24", 1 << 24, false),
    ] {
        ctor.set(name, Long { bits, unsigned }.object(ctx)?)?;
    }
    Ok(())
}

pub(crate) fn register_long<'js>(bson: &Object<'js>) -> Result<Object<'js>> {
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
    register_constructors(&ctor)?;
    register_operators(&proto)?;
    register_comparisons(&proto)?;
    register_conversions(&proto)?;
    register_aliases(&proto)?;
    register_constants(&ctor)?;
    Ok(ctor)
}

/// Wire encoding uses numeric properties even on BSON-shaped user objects.
pub(super) fn wire_words(value: &Object<'_>) -> Result<(i32, i32)> {
    Ok((value.get("low")?, value.get("high")?))
}

pub(crate) fn to_bson(value: &Object<'_>) -> Result<i64> {
    let (low, high) = wire_words(value)?;
    Ok(Long::new(low, high, false).bits.cast_signed())
}

pub(crate) fn from_bson<'js>(ctx: &Ctx<'js>, value: i64) -> Result<Value<'js>> {
    Ok(Long { bits: value.cast_unsigned(), unsigned: false }.object(ctx)?.into_value())
}
