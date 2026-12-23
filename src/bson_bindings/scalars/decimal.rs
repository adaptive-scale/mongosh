use std::{str::FromStr, sync::LazyLock};

use mongodb::bson::{decimal128::ParseError, Decimal128};
use regex::Regex;
use rquickjs::{
    function::{Rest, This},
    Ctx, Error, Exception, Object, Result, TypedArray, Value,
};

use super::super::{
    argument, bson_error, buffer, call, class, constructor, describe, method, show, static_method, tagged,
};

const MIN_EXPONENT: i32 = -6176;
const MAX_EXPONENT: i32 = 6111;
const MIN_UNCLAMPED_EXPONENT: i32 = -(1 << 14);
/// The BSON library refuses longer strings.
const MAX_LENGTH: usize = 7000;
const PRECISION: usize = 34;
const MAX_DIGITS: i32 = 34;

/// The length of a part of a string that is at most [`MAX_LENGTH`] long.
fn digit_count(digits: &str) -> i32 {
    i32::try_from(digits.len()).expect("the string has a limited length")
}

fn decimal_bytes<'js>(ctx: &Ctx<'js>, input: &str) -> Result<TypedArray<'js, u8>> {
    static COEFFICIENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)$").unwrap());
    static POWER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?[0-9]+$").unwrap());
    let invalid = || decimal_error(ctx, input, &DecimalError::Invalid);
    let reason = |reason| decimal_error(ctx, input, &DecimalError::Reason(reason));
    if input.len() >= MAX_LENGTH {
        return Err(invalid());
    }
    let (base, exponent) = match input.split_once(['e', 'E']) {
        Some((base, power)) => {
            let coefficient = base.trim_start_matches(['+', '-']);
            if !coefficient.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.') {
                return Err(invalid());
            }
            if power.is_empty() || matches!(power, "+" | "-") {
                return Err(reason("missing exponent power"));
            }
            if coefficient.is_empty() {
                return Err(reason("missing exponent base"));
            }
            if !COEFFICIENT.is_match(base) || !POWER.is_match(power) {
                return Err(invalid());
            }
            let power =
                power.parse::<i32>().unwrap_or_else(|_| if power.starts_with('-') { i32::MIN } else { i32::MAX });
            (base, power)
        }
        None => (input, 0),
    };
    if input.is_empty() || base.trim_start_matches(['+', '-']) == "." {
        return Err(invalid());
    }
    let fractional = base.split_once('.').map_or(0, |(_, digits)| digit_count(digits));
    let effective_exponent = exponent.saturating_sub(fractional);
    let normalized = if effective_exponent < MIN_UNCLAMPED_EXPONENT {
        Some(format!("{base}E{}", MIN_EXPONENT + fractional))
    } else if effective_exponent > MAX_EXPONENT + MAX_DIGITS {
        if base.bytes().any(|byte| matches!(byte, b'1'..=b'9')) {
            return Err(reason("overflow"));
        }
        let sign = if base.starts_with('-') { "-" } else { "" };
        Some(format!("{sign}0E{MAX_EXPONENT}"))
    } else {
        None
    };
    let parsed = Decimal128::from_str(normalized.as_deref().unwrap_or(input)).map_err(|error| {
        let coefficient: String = base.chars().filter(char::is_ascii_digit).collect();
        let digits = digit_count(coefficient.trim_start_matches('0'));
        let below_minimum = digits <= MAX_DIGITS && effective_exponent.saturating_add(digits) <= MIN_EXPONENT;
        match error {
            ParseError::EmptyExponent => reason("missing exponent power"),
            ParseError::Overflow => reason("overflow"),
            ParseError::Underflow => reason("exponent underflow"),
            ParseError::InexactRounding if below_minimum => reason("exponent underflow"),
            ParseError::InexactRounding => reason("inexact rounding"),
            _ => invalid(),
        }
    })?;
    buffer::from_bytes(ctx, &parsed.bytes())
}

fn decimal<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    let bytes = if let Some(input) = input.as_string() {
        decimal_bytes(&ctx, &input.to_string()?)?
    } else if let Some(bytes) = input.as_object().and_then(Object::as_typed_array::<u8>) {
        if bytes.len() != 16 {
            return Err(bson_error(&ctx, "Decimal128 must take a Buffer of 16 bytes"));
        }
        bytes.clone()
    } else {
        return Err(bson_error(&ctx, "Decimal128 must take a Buffer or string"));
    };
    tagged(&ctx, "bytes", bytes)
}

fn decimal_string_input(ctx: &Ctx<'_>, input: Value<'_>) -> Result<String> {
    let Some(text) = input.as_string() else {
        let message = if input.is_null() || input.is_undefined() {
            let name = if input.is_null() { "null" } else { "undefined" };
            format!("Cannot read properties of {name} (reading 'length')")
        } else {
            "e.match is not a function".into()
        };
        return Err(Exception::throw_type(ctx, &message));
    };
    text.to_string()
}

fn decimal_from_string<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let text = decimal_string_input(&ctx, argument(&ctx, &args, 0))?;
    constructor(&ctx, "Decimal128")?.construct((decimal_bytes(&ctx, &text)?,))
}

/// The parts of a finite decimal string.
struct DecimalText<'a> {
    text: &'a str,
    sign: &'a str,
    /// The digits, with the decimal point.
    base: &'a str,
    fractional_digits: i32,
    /// The digits, without the decimal point.
    coefficient: String,
    power: i32,
}

enum DecimalError {
    Invalid,
    Reason(&'static str),
}

impl<'a> DecimalText<'a> {
    fn parse(text: &'a str) -> std::result::Result<Self, DecimalError> {
        static FINITE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^([+-]?)([0-9]+|[0-9]*\.[0-9]*)?([eE])?([+-]?)([0-9]*)$").unwrap());
        let parts = FINITE.captures(text).ok_or(DecimalError::Invalid)?;
        let part = |index| parts.get(index).map(|part| part.as_str()).unwrap_or_default();
        let (sign, base, exponent_sign, exponent) = (part(1), part(2), part(4), part(5));
        let has_exponent = parts.get(3).is_some();
        if has_exponent && exponent.is_empty() {
            return Err(DecimalError::Reason("missing exponent power"));
        }
        if has_exponent && base.is_empty() {
            return Err(DecimalError::Reason("missing exponent base"));
        }
        if !has_exponent && (!exponent_sign.is_empty() || !exponent.is_empty()) {
            return Err(DecimalError::Reason("missing e before exponent"));
        }
        let (whole, fractional) = base.split_once('.').unwrap_or((base, ""));
        if whole.is_empty() && fractional.is_empty() {
            return Err(DecimalError::Invalid);
        }
        let out_of_range = if exponent_sign == "-" { i32::MIN } else { i32::MAX };
        let power = if has_exponent { format!("{exponent_sign}{exponent}").parse().unwrap_or(out_of_range) } else { 0 };
        Ok(Self {
            text,
            sign,
            base,
            fractional_digits: digit_count(fractional),
            coefficient: format!("{whole}{fractional}"),
            power,
        })
    }

    /// Round to the digits that a Decimal128 can hold.
    fn rounded(&self) -> std::result::Result<String, DecimalError> {
        let sign = self.sign;
        let digits = self.coefficient.trim_start_matches('0');
        let mut exponent = self.power.saturating_sub(self.fractional_digits);
        // The BSON parser clamps extremely negative exponents before shifting the coefficient.
        if exponent < MIN_UNCLAMPED_EXPONENT {
            exponent = MIN_EXPONENT;
        }
        if digits.is_empty() {
            return Ok(format!("{sign}0E{}", exponent.clamp(MIN_EXPONENT, MAX_EXPONENT)));
        }
        let (stored, rounded) = digits.split_at(digits.len().min(PRECISION));
        if exponent > MAX_EXPONENT {
            if exponent > MAX_EXPONENT + MAX_DIGITS - digit_count(stored) {
                return Err(DecimalError::Reason("overflow"));
            }
            return Ok(format!("{sign}{digits}E{exponent}"));
        }

        // The BSON parser uses offsets into the original text to find the digits
        // it rounds away, including a radix-point offset even before the point.
        let raw_digits = self.text.as_bytes();
        let start = sign.len() + self.coefficient.len() - digits.len() + usize::from(self.base.contains('.'));
        let mut significant = digits.len();
        while significant > 1 && raw_digits.get(start + significant - 1) == Some(&b'0') {
            significant -= 1;
        }
        exponent += digit_count(rounded);
        if exponent > MAX_EXPONENT {
            return Err(DecimalError::Reason("overflow"));
        }
        let shift = usize::try_from(MIN_EXPONENT.saturating_sub(exponent)).unwrap_or(0);
        let kept = stored.len().saturating_sub(shift);
        exponent = exponent.max(MIN_EXPONENT);
        if kept == 0 {
            let coefficient = if significant < stored.len() { "0" } else { &digits[..1] };
            return Ok(format!("{sign}{coefficient}E{exponent}"));
        }
        let mut coefficient: u128 = digits[..kept].parse().expect("at most 34 decimal digits");
        if kept < significant && self.rounds_up(start + kept, coefficient % 2 == 1) {
            coefficient += 1;
            if coefficient.to_string().len() > kept {
                if exponent == MAX_EXPONENT {
                    return Ok(format!("{sign}Infinity"));
                }
                coefficient /= 10;
                exponent += 1;
            }
        }
        Ok(format!("{sign}{coefficient}E{exponent}"))
    }

    /// Whether dropping the digits from an offset on rounds away from zero.
    /// A tie rounds to an even digit.
    fn rounds_up(&self, dropped: usize, odd: bool) -> bool {
        let raw_digits = self.text.as_bytes();
        let next = raw_digits.get(dropped).copied().filter(u8::is_ascii_digit).unwrap_or(b'0');
        let tail = raw_digits.get(dropped + 1..self.sign.len() + self.base.len()).unwrap_or_default();
        next > b'5' || next == b'5' && (odd || tail.iter().any(|digit| (b'1'..=b'9').contains(digit)))
    }
}

fn decimal_with_rounding<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let text = decimal_string_input(&ctx, argument(&ctx, &args, 0))?;
    let normalized = if text.len() >= MAX_LENGTH {
        Err(DecimalError::Invalid)
    } else if matches!(text.trim_start_matches(['+', '-']).to_ascii_lowercase().as_str(), "nan" | "inf" | "infinity") {
        Ok(text.clone())
    } else {
        DecimalText::parse(&text).and_then(|decimal| decimal.rounded())
    };
    let normalized = normalized.map_err(|error| decimal_error(&ctx, &text, &error))?;
    constructor(&ctx, "Decimal128")?.construct((decimal_bytes(&ctx, &normalized)?,))
}

fn decimal_error(ctx: &Ctx<'_>, text: &str, error: &DecimalError) -> Error {
    bson_error(
        ctx,
        match error {
            DecimalError::Invalid => format!("{text} not a valid Decimal128 string"),
            DecimalError::Reason(reason) => format!("\"{text}\" is not a valid Decimal128 string - {reason}"),
        },
    )
}

fn decimal_string(This(object): This<Object<'_>>) -> Result<String> {
    let bytes: TypedArray<u8> = bytes(&object)?;
    let bytes = raw_bytes(&bytes).ok_or_else(|| bson_error(object.ctx(), "invalid Decimal128"))?;
    Ok(Decimal128::from_bytes(bytes).to_string())
}

fn decimal_json(This(object): This<Object<'_>>) -> Result<Object<'_>> {
    let string: Value = call(&object, "toString", ())?;
    tagged(object.ctx(), "$numberDecimal", string)
}

pub(super) fn register<'js>(bson: &Object<'js>) -> Result<()> {
    let prototype = Object::new(bson.ctx().clone())?;
    let ctor = class(bson, "Decimal128", 1, prototype.clone(), decimal)?;
    describe(&prototype, "Decimal128", |This(object): This<Object<'js>>, Rest(args)| {
        let ctx = object.ctx();
        let text: Value = call(&object, "toString", ())?;
        Ok::<_, Error>(format!("Decimal128({})", show(ctx, text, &argument(ctx, &args, 1))?))
    })?;
    method(&prototype, "toString", 0, decimal_string)?;
    method(&prototype, "toJSON", 0, decimal_json)?;
    method(&prototype, "toExtendedJSON", 0, decimal_json)?;
    static_method(&ctor, "fromString", 1, decimal_from_string)?;
    static_method(&ctor, "fromStringWithRounding", 1, decimal_with_rounding).map(drop)
}

pub(crate) fn to_bson(object: &Object<'_>) -> Result<Decimal128> {
    let bytes: Object = bytes(object)?;
    let raw = bytes
        .as_typed_array::<u8>()
        .and_then(raw_bytes)
        .ok_or_else(|| bson_error(object.ctx(), "invalid Decimal128"))?;
    Ok(Decimal128::from_bytes(raw))
}

fn bytes<'js, T: rquickjs::FromJs<'js>>(object: &Object<'js>) -> Result<T> {
    object.get("bytes")
}

fn raw_bytes(bytes: &TypedArray<'_, u8>) -> Option<[u8; 16]> {
    crate::js::bytes(bytes).try_into().ok()
}
